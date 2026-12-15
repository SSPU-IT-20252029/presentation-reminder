use chrono::{NaiveDate, NaiveTime, Utc};
use rusqlite::Connection;

use crate::db::models::{Item, ItemSource, ItemStatus, Schedule, ScheduleStatus};
use crate::db::queries as q;
use crate::domain::dates;
use crate::domain::holidays;
use crate::error::DomainError;

pub struct NewSchedule<'a> {
    pub guild_id: i64,
    pub channel_id: i64,
    pub title: &'a str,
    pub class_weekday: u32,
    pub timezone: &'a str,
    pub class_time: NaiveTime,
    pub start_date: NaiveDate,
    pub log_channel_id: Option<i64>,
}

#[derive(Debug)]
pub struct Outcome {
    pub schedule: Schedule,
    pub item: Option<Item>,
    pub next: Option<Item>,
    pub action: &'static str,
    pub detail: String,
}

pub fn create(
    conn: &mut Connection,
    new: NewSchedule<'_>,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    if new.title.trim().is_empty() {
        return Err(DomainError::InvalidInput(
            "schedule title cannot be empty".to_string(),
        ));
    }
    if !(1..=7).contains(&new.class_weekday) {
        return Err(DomainError::InvalidInput(
            "class day must be a weekday".to_string(),
        ));
    }
    if !dates::is_on(new.class_weekday, new.start_date) {
        let suggested = dates::next_on_or_after(new.class_weekday, new.start_date);
        return Err(DomainError::InvalidInput(format!(
            "{} is not a {}. The next one is {}.",
            new.start_date,
            dates::weekday_name(new.class_weekday),
            suggested
        )));
    }

    let tx = conn.transaction()?;
    let schedule_id = q::insert_schedule(
        &tx,
        new.guild_id,
        new.channel_id,
        new.title.trim(),
        new.class_weekday,
        new.timezone,
        new.class_time,
        new.start_date,
        new.log_channel_id,
    )?;
    let detail = format!(
        "Created schedule \"{}\" for {}",
        new.title.trim(),
        dates::weekday_name(new.class_weekday)
    );
    q::insert_transition(
        &tx,
        schedule_id,
        None,
        "schedule_created",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    let schedule = q::get_schedule(conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    Ok(Outcome {
        schedule,
        item: None,
        next: None,
        action: "schedule_created",
        detail,
    })
}

pub fn append_items(
    conn: &mut Connection,
    schedule_id: i64,
    entries: &[(String, String, Vec<i64>)],
    source: ItemSource,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    if entries.is_empty() {
        return Err(DomainError::InvalidInput(
            "there are no entries to add".to_string(),
        ));
    }
    for (who, _, _) in entries {
        if who.trim().is_empty() {
            return Err(DomainError::InvalidInput(
                "a presenter name cannot be empty".to_string(),
            ));
        }
    }

    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let base = q::next_position(&tx, schedule_id)?;

    for (offset, (who, theme, discord_ids)) in entries.iter().enumerate() {
        let item_id = q::insert_item(
            &tx,
            schedule_id,
            base + offset as i64,
            who.trim(),
            theme.trim(),
            source,
        )?;
        q::insert_item_mentions(&tx, item_id, discord_ids)?;
    }

    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;

    let (action, detail) = match source {
        ItemSource::Csv => (
            "imported",
            format!("Imported {} schedule entries from CSV", entries.len()),
        ),
        ItemSource::Manual => (
            "item_added",
            format!("Added {} to the queue", entries[0].0.trim()),
        ),
    };
    q::insert_transition(&tx, schedule_id, None, action, &detail, actor_id)?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: None,
        next: q::current_item(conn, schedule_id)?,
        action,
        detail,
    })
}

pub fn add_item(
    conn: &mut Connection,
    schedule_id: i64,
    who: &str,
    theme: &str,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    append_items(
        conn,
        schedule_id,
        &[(who.to_string(), theme.to_string(), Vec::new())],
        ItemSource::Manual,
        actor_id,
    )
}

pub fn advance(
    conn: &mut Connection,
    schedule_id: i64,
    expected_item_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let current = q::current_item(&tx, schedule_id)?.ok_or(DomainError::Conflict(
        "there are no presenters left in this schedule",
    ))?;

    if current.id != expected_item_id {
        return Err(DomainError::AlreadyAdvanced);
    }

    let changed = q::mark_advanced(&tx, expected_item_id, Utc::now())?;
    if changed == 0 {
        return Err(DomainError::AlreadyAdvanced);
    }

    // The done item's date already includes the current week offset, so the
    // offset must not be applied again to the items after it.
    q::set_week_offset(&tx, schedule_id, 0)?;
    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;
    let detail = format!("Advanced past {}.", current.who);
    q::insert_transition(
        &tx,
        schedule_id,
        Some(expected_item_id),
        "advanced",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    let finished = q::get_item(conn, expected_item_id)?;
    Ok(Outcome {
        schedule,
        item: finished,
        next: q::current_item(conn, schedule_id)?,
        action: "advanced",
        detail,
    })
}

pub fn mark_next_presented(
    conn: &mut Connection,
    schedule_id: i64,
    expected_item_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let pending: Vec<Item> = q::get_items(&tx, schedule_id)?
        .into_iter()
        .filter(|item| item.status == ItemStatus::Pending)
        .collect();
    let current = pending.first().ok_or(DomainError::Conflict(
        "there are no presenters left in this schedule",
    ))?;
    if current.id != expected_item_id {
        return Err(DomainError::AlreadyAdvanced);
    }
    let next = pending.get(1).ok_or(DomainError::Conflict(
        "there is no next presenter to mark as done",
    ))?;
    let slot_date = current.scheduled_date.ok_or(DomainError::Conflict(
        "the current presentation has no date",
    ))?;

    let changed = q::mark_done_at(&tx, next.id, slot_date, Utc::now())?;
    if changed == 0 {
        return Err(DomainError::AlreadyAdvanced);
    }

    // The done item's date includes the current week offset, so the offset must
    // not be applied again to the presenter moving into the next slot.
    q::set_week_offset(&tx, schedule_id, 0)?;
    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;

    let moved = q::get_item(&tx, current.id)?;
    let detail = match moved.and_then(|item| item.scheduled_date) {
        Some(date) => format!(
            "Marked {} as done in the current slot; {} moved to {}.",
            next.who, current.who, date
        ),
        None => format!(
            "Marked {} as done in the current slot; {} moved to the next session.",
            next.who, current.who
        ),
    };
    q::insert_transition(
        &tx,
        schedule_id,
        Some(next.id),
        "next_presented",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: q::get_item(conn, next.id)?,
        next: q::current_item(conn, schedule_id)?,
        action: "next_presented",
        detail,
    })
}

pub fn undo_last_done(
    conn: &mut Connection,
    schedule_id: i64,
    expected_item_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let items = q::get_items(&tx, schedule_id)?;
    let latest = items
        .iter()
        .filter(|item| item.status == ItemStatus::Done)
        .max_by(|left, right| {
            left.done_at
                .cmp(&right.done_at)
                .then(left.id.cmp(&right.id))
        })
        .ok_or(DomainError::Conflict(
            "there is no completed presentation to undo",
        ))?;

    if latest.id != expected_item_id {
        return Err(DomainError::Conflict(
            "the last completed presentation changed; refresh the schedule",
        ));
    }

    let changed = q::undo_done(&tx, latest.id)?;
    if changed == 0 {
        return Err(DomainError::Conflict(
            "that presentation is no longer completed",
        ));
    }

    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;
    let detail = format!("Restored {} to the queue.", latest.who);
    q::insert_transition(
        &tx,
        schedule_id,
        Some(latest.id),
        "undone",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: q::get_item(conn, latest.id)?,
        next: q::current_item(conn, schedule_id)?,
        action: "undone",
        detail,
    })
}

pub fn skip(
    conn: &mut Connection,
    item_id: i64,
    move_to_end: bool,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let item = q::get_item(&tx, item_id)?.ok_or(DomainError::NotFound("presentation item"))?;
    let schedule = load_active_schedule(&tx, item.schedule_id)?;

    match item.status {
        ItemStatus::Archived => {
            return Err(DomainError::Conflict(
                "that presentation item is removed; restore it first",
            ));
        }
        ItemStatus::Done => {
            return Err(DomainError::Conflict(
                "that presentation item is already done",
            ));
        }
        ItemStatus::Skipped if !move_to_end => {
            return Err(DomainError::Conflict(
                "that presentation item is already skipped",
            ));
        }
        ItemStatus::Pending | ItemStatus::Skipped => {}
    }

    let detail = if move_to_end {
        let position = q::next_position(&tx, item.schedule_id)?;
        q::update_item_position(&tx, item.id, position)?;
        q::set_item_status(&tx, item.id, ItemStatus::Pending, None, None)?;
        format!(
            "Skipped {} and moved them to the end of the queue.",
            item.who
        )
    } else {
        q::set_item_status(&tx, item.id, ItemStatus::Skipped, None, None)?;
        format!("Marked {} as skipped.", item.who)
    };

    recompute_dates(&tx, item.schedule_id)?;
    q::touch_schedule(&tx, item.schedule_id)?;
    q::insert_transition(
        &tx,
        item.schedule_id,
        Some(item.id),
        "skipped",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: q::get_item(conn, item_id)?,
        next: q::current_item(conn, item.schedule_id)?,
        action: "skipped",
        detail,
    })
}

pub fn reschedule(
    conn: &mut Connection,
    item_id: i64,
    target: NaiveDate,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let item = q::get_item(&tx, item_id)?.ok_or(DomainError::NotFound("presentation item"))?;
    let schedule = load_active_schedule(&tx, item.schedule_id)?;

    if item.status != ItemStatus::Pending {
        return Err(DomainError::Conflict(
            "only pending presentation items can be rescheduled",
        ));
    }
    if !dates::is_on(schedule.class_weekday, target) {
        return Err(DomainError::NotClassDay(target.to_string()));
    }
    if item.scheduled_date == Some(target) {
        return Err(DomainError::InvalidInput(
            "that presenter is already scheduled for that date".to_string(),
        ));
    }

    let mut ordered: Vec<Item> = q::get_items(&tx, schedule.id)?
        .into_iter()
        .filter(|entry| entry.status != ItemStatus::Archived)
        .collect();
    let from = ordered
        .iter()
        .position(|entry| entry.id == item.id)
        .ok_or(DomainError::NotFound("presentation item"))?;
    let to = ordered
        .iter()
        .position(|entry| {
            entry.status == ItemStatus::Pending && entry.scheduled_date == Some(target)
        })
        .ok_or(DomainError::DateNotInQueue)?;

    let moving = ordered.remove(from);
    ordered.insert(to, moving);
    for (index, entry) in ordered.iter().enumerate() {
        if entry.position != index as i64 {
            q::update_item_position(&tx, entry.id, index as i64)?;
        }
    }

    recompute_dates(&tx, schedule.id)?;
    q::touch_schedule(&tx, schedule.id)?;
    let from_label = item
        .scheduled_date
        .map(|date| date.to_string())
        .unwrap_or_else(|| "TBD".to_string());
    let detail = format!(
        "Rescheduled {} from {} to {}.",
        item.who, from_label, target
    );
    q::insert_transition(
        &tx,
        schedule.id,
        Some(item.id),
        "rescheduled",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: q::get_item(conn, item_id)?,
        next: q::current_item(conn, item.schedule_id)?,
        action: "rescheduled",
        detail,
    })
}

pub fn remove_item(
    conn: &mut Connection,
    item_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let item = q::get_item(&tx, item_id)?.ok_or(DomainError::NotFound("presentation item"))?;
    let schedule = load_active_schedule(&tx, item.schedule_id)?;

    if item.status == ItemStatus::Archived {
        return Err(DomainError::Conflict(
            "that presentation item is already removed",
        ));
    }

    q::set_item_status(&tx, item.id, ItemStatus::Archived, None, Some(Utc::now()))?;
    recompute_dates(&tx, item.schedule_id)?;
    q::touch_schedule(&tx, item.schedule_id)?;
    let detail = format!("Removed {} from the schedule.", item.who);
    q::insert_transition(
        &tx,
        item.schedule_id,
        Some(item.id),
        "item_removed",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: q::get_item(conn, item_id)?,
        next: q::current_item(conn, item.schedule_id)?,
        action: "item_removed",
        detail,
    })
}

pub fn restore_item(
    conn: &mut Connection,
    item_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let item = q::get_item(&tx, item_id)?.ok_or(DomainError::NotFound("presentation item"))?;
    let schedule = load_active_schedule(&tx, item.schedule_id)?;

    if item.status != ItemStatus::Archived {
        return Err(DomainError::Conflict(
            "that presentation item is not removed",
        ));
    }

    q::shift_positions_from(&tx, item.schedule_id, item.position)?;
    q::set_item_status(&tx, item.id, ItemStatus::Pending, None, None)?;
    q::update_item_position(&tx, item.id, item.position)?;
    recompute_dates(&tx, item.schedule_id)?;
    q::touch_schedule(&tx, item.schedule_id)?;
    let detail = format!("Restored {} to the schedule.", item.who);
    q::insert_transition(
        &tx,
        item.schedule_id,
        Some(item.id),
        "item_restored",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: q::get_item(conn, item_id)?,
        next: q::current_item(conn, item.schedule_id)?,
        action: "item_restored",
        detail,
    })
}

pub fn remove_schedule(
    conn: &mut Connection,
    schedule_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let schedule = q::get_schedule(&tx, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    if schedule.status == ScheduleStatus::Archived {
        return Err(DomainError::Conflict("that schedule is already removed"));
    }

    q::set_schedule_status(&tx, schedule_id, ScheduleStatus::Archived, Some(Utc::now()))?;
    let detail = format!("Removed schedule \"{}\".", schedule.title);
    q::insert_transition(
        &tx,
        schedule_id,
        None,
        "schedule_removed",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    let schedule = q::get_schedule(conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    Ok(Outcome {
        schedule,
        item: None,
        next: None,
        action: "schedule_removed",
        detail,
    })
}

pub fn restore_schedule(
    conn: &mut Connection,
    schedule_id: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let schedule = q::get_schedule(&tx, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    if schedule.status != ScheduleStatus::Archived {
        return Err(DomainError::Conflict("that schedule is not removed"));
    }

    q::set_schedule_status(&tx, schedule_id, ScheduleStatus::Active, None)?;
    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;
    let detail = format!("Restored schedule \"{}\".", schedule.title);
    q::insert_transition(
        &tx,
        schedule_id,
        None,
        "schedule_restored",
        &detail,
        actor_id,
    )?;
    tx.commit()?;

    let schedule = q::get_schedule(conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    Ok(Outcome {
        schedule,
        item: None,
        next: q::current_item(conn, schedule_id)?,
        action: "schedule_restored",
        detail,
    })
}

pub fn shift_weeks(
    conn: &mut Connection,
    schedule_id: i64,
    delta: i64,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    if delta == 0 {
        return Err(DomainError::InvalidInput(
            "the week shift cannot be zero".to_string(),
        ));
    }

    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let has_pending = q::get_items(&tx, schedule_id)?
        .iter()
        .any(|item| item.status == ItemStatus::Pending);
    if !has_pending {
        return Err(DomainError::Conflict(
            "there are no upcoming presenters to move",
        ));
    }

    let new_offset = schedule.week_offset + delta;
    if new_offset < 0 {
        return Err(DomainError::Conflict(
            "the schedule is already at its earliest week",
        ));
    }

    q::set_week_offset(&tx, schedule_id, new_offset)?;
    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;

    let weeks = delta.abs();
    let plural = if weeks == 1 { "" } else { "s" };
    let direction = if delta > 0 { "later" } else { "earlier" };
    let detail = format!("Moved all upcoming presentations {weeks} week{plural} {direction}.");
    q::insert_transition(&tx, schedule_id, None, "weeks_shifted", &detail, actor_id)?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: None,
        next: q::current_item(conn, schedule_id)?,
        action: "weeks_shifted",
        detail,
    })
}

pub fn add_holidays(
    conn: &mut Connection,
    schedule_id: i64,
    start: NaiveDate,
    end: Option<NaiveDate>,
    reason: &str,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let end = end.unwrap_or(start);
    if end < start {
        return Err(DomainError::InvalidInput(
            "the end date cannot be before the start date".to_string(),
        ));
    }
    let days = (end - start).num_days() + 1;
    if days > 366 {
        return Err(DomainError::InvalidInput(
            "a no-school range cannot be longer than 366 days".to_string(),
        ));
    }

    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let mut date = start;
    loop {
        q::insert_schedule_holiday(&tx, schedule_id, date, reason.trim())?;
        if date == end {
            break;
        }
        date += chrono::Duration::days(1);
    }

    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;
    let detail = if start == end {
        format!("Marked {start} as a no-school day.")
    } else {
        format!("Marked {start} through {end} as no-school days.")
    };
    q::insert_transition(&tx, schedule_id, None, "holiday_added", &detail, actor_id)?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: None,
        next: q::current_item(conn, schedule_id)?,
        action: "holiday_added",
        detail,
    })
}

pub fn remove_holiday(
    conn: &mut Connection,
    schedule_id: i64,
    date: NaiveDate,
    actor_id: Option<i64>,
) -> Result<Outcome, DomainError> {
    let tx = conn.transaction()?;
    let schedule = load_active_schedule(&tx, schedule_id)?;
    let removed = q::delete_schedule_holiday(&tx, schedule_id, date)?;
    if removed == 0 {
        return Err(DomainError::Conflict(
            "that date is not marked as a no-school day",
        ));
    }

    recompute_dates(&tx, schedule_id)?;
    q::touch_schedule(&tx, schedule_id)?;
    let detail = format!("Removed {date} from the no-school days.");
    q::insert_transition(&tx, schedule_id, None, "holiday_removed", &detail, actor_id)?;
    tx.commit()?;

    Ok(Outcome {
        schedule,
        item: None,
        next: q::current_item(conn, schedule_id)?,
        action: "holiday_removed",
        detail,
    })
}

pub fn recompute_all_active(conn: &Connection) -> Result<usize, DomainError> {
    let schedules = q::list_active_schedules(conn)?;
    for schedule in &schedules {
        recompute_dates(conn, schedule.id)?;
    }
    Ok(schedules.len())
}

pub fn recompute_dates(conn: &Connection, schedule_id: i64) -> Result<(), DomainError> {
    let schedule = q::get_schedule(conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    let items = q::get_items(conn, schedule_id)?;
    let custom_holidays = q::list_schedule_holidays(conn, schedule_id)?;

    let last_done = items
        .iter()
        .filter(|item| item.status == ItemStatus::Done)
        .filter_map(|item| item.scheduled_date)
        .max();

    let base = match last_done {
        Some(date) => dates::next_after(schedule.class_weekday, date),
        None => schedule.start_date,
    };
    let base = dates::add_weeks(base, schedule.week_offset);

    let mut next_date =
        holidays::next_school_day_on_or_after(schedule.class_weekday, base, &custom_holidays);

    for item in items
        .iter()
        .filter(|item| item.status == ItemStatus::Pending)
    {
        if item.scheduled_date != Some(next_date) {
            q::clear_reminder_deliveries(conn, item.id)?;
            q::update_item_date(conn, item.id, next_date)?;
        }
        next_date =
            holidays::next_school_day_after(schedule.class_weekday, next_date, &custom_holidays);
    }

    Ok(())
}

fn load_active_schedule(conn: &Connection, schedule_id: i64) -> Result<Schedule, DomainError> {
    let schedule = q::get_schedule(conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    if schedule.status == ScheduleStatus::Archived {
        return Err(DomainError::Archived);
    }
    Ok(schedule)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Pool;
    use chrono::NaiveDate;

    fn pool() -> Pool {
        crate::db::memory_pool().expect("in-memory database")
    }

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn new_schedule() -> NewSchedule<'static> {
        NewSchedule {
            guild_id: 1,
            channel_id: 2,
            title: "Physics",
            class_weekday: 5,
            timezone: "UTC",
            class_time: NaiveTime::from_hms_opt(8, 0, 0).unwrap(),
            start_date: date(2026, 12, 4),
            log_channel_id: None,
        }
    }

    fn seeded(pool: &Pool, names: &[(&str, &str)]) -> Schedule {
        let mut conn = pool.get().unwrap();
        let schedule = create(&mut conn, new_schedule(), Some(9)).unwrap().schedule;
        let entries: Vec<(String, String, Vec<i64>)> = names
            .iter()
            .map(|(who, theme)| (who.to_string(), theme.to_string(), Vec::new()))
            .collect();
        append_items(
            &mut conn,
            schedule.id,
            &entries,
            ItemSource::Manual,
            Some(9),
        )
        .unwrap();
        schedule
    }

    fn items(conn: &rusqlite::Connection, schedule_id: i64) -> Vec<Item> {
        q::get_items(conn, schedule_id).unwrap()
    }

    #[test]
    fn create_rejects_wrong_weekday_and_empty_title() {
        let pool = pool();
        let mut conn = pool.get().unwrap();

        let mut wrong_day = new_schedule();
        wrong_day.start_date = date(2026, 12, 7);
        let error = create(&mut conn, wrong_day, None).unwrap_err();
        assert!(matches!(error, DomainError::InvalidInput(_)));

        let mut empty_title = new_schedule();
        empty_title.title = "   ";
        let error = create(&mut conn, empty_title, None).unwrap_err();
        assert!(matches!(error, DomainError::InvalidInput(_)));
    }

    #[test]
    fn dates_are_assigned_weekly_from_start() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let conn = pool.get().unwrap();
        let items = items(&conn, schedule.id);

        assert_eq!(items[0].scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(items[1].scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(items[2].scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn advance_marks_done_and_moves_dates_forward() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B")]);
        let mut conn = pool.get().unwrap();
        let current = q::current_item(&conn, schedule.id).unwrap().unwrap();

        let outcome = advance(&mut conn, schedule.id, current.id, Some(9)).unwrap();
        assert_eq!(outcome.item.unwrap().status, ItemStatus::Done);

        let next = outcome.next.unwrap();
        assert_eq!(next.who, "Bob");
        assert_eq!(next.scheduled_date, Some(date(2026, 12, 11)));

        let stale = advance(&mut conn, schedule.id, current.id, Some(9)).unwrap_err();
        assert!(matches!(stale, DomainError::AlreadyAdvanced));
    }

    #[test]
    fn advancing_last_item_empties_the_queue() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A")]);
        let mut conn = pool.get().unwrap();
        let current = q::current_item(&conn, schedule.id).unwrap().unwrap();

        let outcome = advance(&mut conn, schedule.id, current.id, None).unwrap();
        assert!(outcome.next.is_none());
        assert!(q::current_item(&conn, schedule.id).unwrap().is_none());
    }

    #[test]
    fn next_presented_marks_next_done_and_moves_current_up() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();
        let alice = q::current_item(&conn, schedule.id).unwrap().unwrap();

        let outcome = mark_next_presented(&mut conn, schedule.id, alice.id, Some(9)).unwrap();
        let done = outcome.item.as_ref().unwrap();
        assert_eq!(done.who, "Bob");
        assert_eq!(done.status, ItemStatus::Done);
        assert_eq!(done.scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(outcome.next.unwrap().who, "Alice");

        let items = items(&conn, schedule.id);
        let by_who = |who: &str| items.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Alice").status, ItemStatus::Pending);
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn next_presented_resets_the_week_offset() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B")]);
        let mut conn = pool.get().unwrap();
        shift_weeks(&mut conn, schedule.id, 1, None).unwrap();
        let alice = q::current_item(&conn, schedule.id).unwrap().unwrap();
        assert_eq!(alice.scheduled_date, Some(date(2026, 12, 11)));

        mark_next_presented(&mut conn, schedule.id, alice.id, None).unwrap();

        let schedule = q::get_schedule(&conn, schedule.id).unwrap().unwrap();
        assert_eq!(schedule.week_offset, 0);
        let items = items(&conn, schedule.id);
        let by_who = |who: &str| items.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Bob").status, ItemStatus::Done);
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn undo_restores_the_last_advanced_presenter() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();
        let alice = q::current_item(&conn, schedule.id).unwrap().unwrap();
        advance(&mut conn, schedule.id, alice.id, None).unwrap();

        let outcome = undo_last_done(&mut conn, schedule.id, alice.id, Some(9)).unwrap();
        assert_eq!(outcome.item.unwrap().status, ItemStatus::Pending);
        assert_eq!(outcome.next.unwrap().who, "Alice");

        let items = items(&conn, schedule.id);
        let by_who = |who: &str| items.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Alice").status, ItemStatus::Pending);
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn undo_restores_a_next_presented_cover() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();
        let alice = q::current_item(&conn, schedule.id).unwrap().unwrap();
        let bob = mark_next_presented(&mut conn, schedule.id, alice.id, None)
            .unwrap()
            .item
            .unwrap();
        assert_eq!(bob.scheduled_date, Some(date(2026, 12, 4)));

        undo_last_done(&mut conn, schedule.id, bob.id, None).unwrap();

        let items = items(&conn, schedule.id);
        let by_who = |who: &str| items.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Bob").status, ItemStatus::Pending);
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn skip_to_end_reorders_dates() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();
        let alice = q::current_item(&conn, schedule.id).unwrap().unwrap();

        skip(&mut conn, alice.id, true, None).unwrap();
        let items = items(&conn, schedule.id);
        let by_who = |who: &str| items.iter().find(|item| item.who == who).unwrap();

        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(
            q::current_item(&conn, schedule.id).unwrap().unwrap().who,
            "Bob"
        );
    }

    #[test]
    fn skip_without_move_resolves_the_slot() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B")]);
        let mut conn = pool.get().unwrap();
        let alice = q::current_item(&conn, schedule.id).unwrap().unwrap();

        skip(&mut conn, alice.id, false, None).unwrap();
        let items = items(&conn, schedule.id);
        assert_eq!(items[0].status, ItemStatus::Skipped);
        assert_eq!(items[1].scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(
            q::current_item(&conn, schedule.id).unwrap().unwrap().who,
            "Bob"
        );
    }

    #[test]
    fn remove_and_restore_shift_dates_cleanly() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();
        let bob = items(&conn, schedule.id)
            .into_iter()
            .find(|item| item.who == "Bob")
            .unwrap();

        remove_item(&mut conn, bob.id, None).unwrap();
        let after_remove = items(&conn, schedule.id);
        let alice = after_remove
            .iter()
            .find(|item| item.who == "Alice")
            .unwrap();
        let carol = after_remove
            .iter()
            .find(|item| item.who == "Carol")
            .unwrap();
        assert_eq!(alice.scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(carol.scheduled_date, Some(date(2026, 12, 11)));

        restore_item(&mut conn, bob.id, None).unwrap();
        let after_restore = items(&conn, schedule.id);
        let by_who = |who: &str| after_restore.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn reschedule_moves_item_to_an_assigned_date() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();
        let carol = items(&conn, schedule.id)
            .into_iter()
            .find(|item| item.who == "Carol")
            .unwrap();

        reschedule(&mut conn, carol.id, date(2026, 12, 4), None).unwrap();
        let items = items(&conn, schedule.id);
        let by_who = |who: &str| items.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 18)));

        let error = reschedule(&mut conn, carol.id, date(2026, 12, 25), None).unwrap_err();
        assert!(matches!(error, DomainError::DateNotInQueue));
    }

    #[test]
    fn schedule_remove_and_restore_preserve_items() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B")]);
        let mut conn = pool.get().unwrap();

        let removed = remove_schedule(&mut conn, schedule.id, None).unwrap();
        assert_eq!(removed.schedule.status, ScheduleStatus::Archived);
        assert!(matches!(
            advance(&mut conn, schedule.id, 1, None).unwrap_err(),
            DomainError::Archived
        ));

        let restored = restore_schedule(&mut conn, schedule.id, None).unwrap();
        assert_eq!(restored.schedule.status, ScheduleStatus::Active);
        assert_eq!(items(&conn, schedule.id).len(), 2);
        assert_eq!(
            q::current_item(&conn, schedule.id).unwrap().unwrap().who,
            "Alice"
        );
    }

    #[test]
    fn reschedule_forward_and_backward_hits_the_target_date() {
        let pool = pool();
        let schedule = seeded(
            &pool,
            &[("Alice", "A"), ("Bob", "B"), ("Carol", "C"), ("Dave", "D")],
        );
        let mut conn = pool.get().unwrap();

        let alice = items(&conn, schedule.id)
            .into_iter()
            .find(|item| item.who == "Alice")
            .unwrap();
        reschedule(&mut conn, alice.id, date(2026, 12, 18), None).unwrap();
        let after = items(&conn, schedule.id);
        let by_who = |who: &str| after.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(by_who("Dave").scheduled_date, Some(date(2027, 1, 8)));

        let dave = items(&conn, schedule.id)
            .into_iter()
            .find(|item| item.who == "Dave")
            .unwrap();
        reschedule(&mut conn, dave.id, date(2026, 12, 4), None).unwrap();
        let after = items(&conn, schedule.id);
        let by_who = |who: &str| after.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Dave").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2027, 1, 8)));
    }

    #[test]
    fn imported_entries_are_appended_and_dated() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A")]);
        let mut conn = pool.get().unwrap();

        let entries = vec![
            ("Bob".to_string(), "B".to_string(), vec![42]),
            ("Carol".to_string(), "C".to_string(), vec![43, 44]),
        ];
        append_items(&mut conn, schedule.id, &entries, ItemSource::Csv, None).unwrap();

        let items = items(&conn, schedule.id);
        assert_eq!(items.len(), 3);
        assert_eq!(items[1].source, ItemSource::Csv);
        assert_eq!(items[2].scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(
            q::get_item_mentions(&conn, items[1].id)
                .unwrap()
                .into_iter()
                .map(|mention| mention.user_id)
                .collect::<Vec<_>>(),
            vec![42]
        );
        assert_eq!(q::get_item_mentions(&conn, items[2].id).unwrap().len(), 2);
    }

    #[test]
    fn changing_dates_clears_old_reminder_deliveries() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B")]);
        let mut conn = pool.get().unwrap();
        let all = items(&conn, schedule.id);
        let alice = all.iter().find(|item| item.who == "Alice").unwrap();
        let bob = all.iter().find(|item| item.who == "Bob").unwrap();

        q::mark_reminder_delivered(&conn, bob.id, "week").unwrap();
        assert!(q::reminder_delivered(&conn, bob.id, "week").unwrap());

        remove_item(&mut conn, alice.id, None).unwrap();
        assert!(!q::reminder_delivered(&conn, bob.id, "week").unwrap());
    }

    #[test]
    fn muting_is_per_item_and_per_user() {
        let pool = pool();
        let mut conn = pool.get().unwrap();
        let schedule = create(&mut conn, new_schedule(), Some(9)).unwrap().schedule;
        let entries = vec![
            ("Alice".to_string(), "A".to_string(), vec![7, 8]),
            ("Bob".to_string(), "B".to_string(), vec![8]),
        ];
        append_items(&mut conn, schedule.id, &entries, ItemSource::Csv, None).unwrap();
        let items = items(&conn, schedule.id);

        assert_eq!(
            q::toggle_item_mute(&conn, items[0].id, 7).unwrap(),
            Some(true)
        );
        assert_eq!(
            q::toggle_item_mute(&conn, items[0].id, 7).unwrap(),
            Some(false)
        );
        assert_eq!(
            q::toggle_item_mute(&conn, items[0].id, 8).unwrap(),
            Some(true)
        );
        assert_eq!(q::toggle_item_mute(&conn, items[1].id, 7).unwrap(), None);
        assert_eq!(
            q::toggle_item_mute(&conn, items[1].id, 8).unwrap(),
            Some(true)
        );
    }

    #[test]
    fn christmas_and_new_year_are_skipped() {
        let pool = pool();
        let mut conn = pool.get().unwrap();
        let mut new = new_schedule();
        new.start_date = date(2026, 12, 18);
        let schedule = create(&mut conn, new, Some(9)).unwrap().schedule;
        let entries = vec![
            ("Alice".to_string(), "A".to_string(), Vec::new()),
            ("Bob".to_string(), "B".to_string(), Vec::new()),
            ("Carol".to_string(), "C".to_string(), Vec::new()),
        ];
        append_items(&mut conn, schedule.id, &entries, ItemSource::Manual, None).unwrap();

        let items = items(&conn, schedule.id);
        assert_eq!(items[0].scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(items[1].scheduled_date, Some(date(2027, 1, 8)));
        assert_eq!(items[2].scheduled_date, Some(date(2027, 1, 15)));
    }

    #[test]
    fn custom_holidays_are_skipped_and_restored() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();

        add_holidays(
            &mut conn,
            schedule.id,
            date(2026, 12, 11),
            None,
            "test",
            None,
        )
        .unwrap();
        let after_add = items(&conn, schedule.id);
        let by_who = |who: &str| after_add.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Alice").scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2027, 1, 8)));

        remove_holiday(&mut conn, schedule.id, date(2026, 12, 11), None).unwrap();
        let after_remove = items(&conn, schedule.id);
        let by_who = |who: &str| after_remove.iter().find(|item| item.who == who).unwrap();
        assert_eq!(by_who("Bob").scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(by_who("Carol").scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn shifting_weeks_moves_every_upcoming_presentation() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B"), ("Carol", "C")]);
        let mut conn = pool.get().unwrap();

        shift_weeks(&mut conn, schedule.id, 1, None).unwrap();
        let shifted = items(&conn, schedule.id);
        assert_eq!(shifted[0].scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(shifted[1].scheduled_date, Some(date(2026, 12, 18)));
        assert_eq!(shifted[2].scheduled_date, Some(date(2027, 1, 8)));

        shift_weeks(&mut conn, schedule.id, -1, None).unwrap();
        let restored = items(&conn, schedule.id);
        assert_eq!(restored[0].scheduled_date, Some(date(2026, 12, 4)));
        assert_eq!(restored[1].scheduled_date, Some(date(2026, 12, 11)));
        assert_eq!(restored[2].scheduled_date, Some(date(2026, 12, 18)));

        let error = shift_weeks(&mut conn, schedule.id, -1, None).unwrap_err();
        assert!(matches!(error, DomainError::Conflict(_)));
    }

    #[test]
    fn advancing_after_a_shift_does_not_shift_twice() {
        let pool = pool();
        let schedule = seeded(&pool, &[("Alice", "A"), ("Bob", "B")]);
        let mut conn = pool.get().unwrap();

        shift_weeks(&mut conn, schedule.id, 1, None).unwrap();
        let current = q::current_item(&conn, schedule.id).unwrap().unwrap();
        assert_eq!(current.scheduled_date, Some(date(2026, 12, 11)));

        advance(&mut conn, schedule.id, current.id, None).unwrap();
        let bob = items(&conn, schedule.id)
            .into_iter()
            .find(|item| item.who == "Bob")
            .unwrap();
        assert_eq!(bob.scheduled_date, Some(date(2026, 12, 18)));
    }

    #[test]
    fn start_date_on_a_public_holiday_is_skipped() {
        let pool = pool();
        let mut conn = pool.get().unwrap();
        let mut new = new_schedule();
        new.start_date = date(2026, 12, 25);
        let schedule = create(&mut conn, new, None).unwrap().schedule;
        let entries = vec![("Alice".to_string(), "A".to_string(), Vec::new())];
        append_items(&mut conn, schedule.id, &entries, ItemSource::Manual, None).unwrap();

        let items = items(&conn, schedule.id);
        assert_eq!(items[0].scheduled_date, Some(date(2027, 1, 8)));
    }

    #[test]
    fn recompute_all_active_covers_every_active_schedule() {
        let pool = pool();
        let mut conn = pool.get().unwrap();
        let first = create(&mut conn, new_schedule(), None).unwrap().schedule;
        let mut second_new = new_schedule();
        second_new.title = "Chemistry";
        let second = create(&mut conn, second_new, None).unwrap().schedule;
        let entries = vec![("Alice".to_string(), "A".to_string(), Vec::new())];
        append_items(&mut conn, first.id, &entries, ItemSource::Manual, None).unwrap();
        append_items(&mut conn, second.id, &entries, ItemSource::Manual, None).unwrap();

        let first_item = q::current_item(&conn, first.id).unwrap().unwrap();
        let second_item = q::current_item(&conn, second.id).unwrap().unwrap();
        q::update_item_date(&conn, first_item.id, date(2027, 1, 1)).unwrap();
        q::update_item_date(&conn, second_item.id, date(2027, 1, 1)).unwrap();

        assert_eq!(recompute_all_active(&conn).unwrap(), 2);
        assert_eq!(
            q::get_item(&conn, first_item.id)
                .unwrap()
                .unwrap()
                .scheduled_date,
            Some(date(2026, 12, 4))
        );
        assert_eq!(
            q::get_item(&conn, second_item.id)
                .unwrap()
                .unwrap()
                .scheduled_date,
            Some(date(2026, 12, 4))
        );

        remove_schedule(&mut conn, second.id, None).unwrap();
        assert_eq!(recompute_all_active(&conn).unwrap(), 1);
    }
}
