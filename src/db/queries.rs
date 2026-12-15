use chrono::{DateTime, NaiveDate, NaiveTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::models::{Item, ItemSource, ItemStatus, Mention, Schedule, ScheduleStatus};

type SqlResult<T> = rusqlite::Result<T>;

pub fn now_string() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn parse_timestamp(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn parse_time(value: &str) -> NaiveTime {
    NaiveTime::parse_from_str(value, "%H:%M")
        .unwrap_or_else(|_| NaiveTime::from_hms_opt(8, 0, 0).expect("08:00 is valid"))
}

fn date_string(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn time_string(time: NaiveTime) -> String {
    time.format("%H:%M").to_string()
}

fn datetime_string(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn map_schedule(row: &Row<'_>) -> SqlResult<Schedule> {
    let start: String = row.get("start_date")?;
    let class_time: String = row.get("class_time")?;
    let created: String = row.get("created_at")?;
    let updated: String = row.get("updated_at")?;
    let archived: Option<String> = row.get("archived_at")?;
    let status: String = row.get("status")?;
    let start_date = parse_date(&start).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(0, "start_date".into(), rusqlite::types::Type::Text)
    })?;

    Ok(Schedule {
        id: row.get("id")?,
        guild_id: row.get("guild_id")?,
        channel_id: row.get("channel_id")?,
        message_id: row.get("message_id")?,
        title: row.get("title")?,
        class_weekday: row.get::<_, i64>("class_weekday")? as u32,
        timezone: row.get("timezone")?,
        class_time: parse_time(&class_time),
        start_date,
        week_offset: row.get("week_offset")?,
        log_channel_id: row.get("log_channel_id")?,
        status: ScheduleStatus::parse(&status),
        created_at: parse_timestamp(&created),
        updated_at: parse_timestamp(&updated),
        archived_at: archived.map(|value| parse_timestamp(&value)),
    })
}

fn map_item(row: &Row<'_>) -> SqlResult<Item> {
    let scheduled: Option<String> = row.get("scheduled_date")?;
    let created: String = row.get("created_at")?;
    let updated: String = row.get("updated_at")?;
    let done: Option<String> = row.get("done_at")?;
    let archived: Option<String> = row.get("archived_at")?;
    let status: String = row.get("status")?;
    let source: String = row.get("source")?;

    Ok(Item {
        id: row.get("id")?,
        schedule_id: row.get("schedule_id")?,
        position: row.get("position")?,
        who: row.get("who")?,
        theme: row.get("theme")?,
        scheduled_date: scheduled.and_then(|value| parse_date(&value)),
        status: ItemStatus::parse(&status),
        source: ItemSource::parse(&source),
        created_at: parse_timestamp(&created),
        updated_at: parse_timestamp(&updated),
        done_at: done.map(|value| parse_timestamp(&value)),
        archived_at: archived.map(|value| parse_timestamp(&value)),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn insert_schedule(
    conn: &Connection,
    guild_id: i64,
    channel_id: i64,
    title: &str,
    class_weekday: u32,
    timezone: &str,
    class_time: NaiveTime,
    start_date: NaiveDate,
    log_channel_id: Option<i64>,
) -> SqlResult<i64> {
    let now = now_string();
    conn.execute(
        "INSERT INTO schedule_messages
            (guild_id, channel_id, message_id, title, class_weekday, timezone,
             class_time, start_date, log_channel_id, status, created_at, updated_at, archived_at)
         VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8, 'active', ?9, ?9, NULL)",
        params![
            guild_id,
            channel_id,
            title,
            class_weekday as i64,
            timezone,
            time_string(class_time),
            date_string(start_date),
            log_channel_id,
            now,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn get_schedule(conn: &Connection, id: i64) -> SqlResult<Option<Schedule>> {
    conn.query_row(
        "SELECT * FROM schedule_messages WHERE id = ?1",
        [id],
        map_schedule,
    )
    .optional()
}

pub fn list_schedules(
    conn: &Connection,
    guild_id: i64,
    include_archived: bool,
) -> SqlResult<Vec<Schedule>> {
    let sql = if include_archived {
        "SELECT * FROM schedule_messages WHERE guild_id = ?1 ORDER BY id"
    } else {
        "SELECT * FROM schedule_messages WHERE guild_id = ?1 AND status = 'active' ORDER BY id"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([guild_id], map_schedule)?;
    rows.collect()
}

pub fn set_message_id(conn: &Connection, id: i64, message_id: i64) -> SqlResult<()> {
    conn.execute(
        "UPDATE schedule_messages SET message_id = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, message_id, now_string()],
    )?;
    Ok(())
}

pub fn clear_message_id(conn: &Connection, id: i64) -> SqlResult<()> {
    conn.execute(
        "UPDATE schedule_messages SET message_id = NULL, updated_at = ?2 WHERE id = ?1",
        params![id, now_string()],
    )?;
    Ok(())
}

pub fn set_schedule_status(
    conn: &Connection,
    id: i64,
    status: ScheduleStatus,
    archived_at: Option<DateTime<Utc>>,
) -> SqlResult<()> {
    conn.execute(
        "UPDATE schedule_messages
            SET status = ?2, archived_at = ?3, updated_at = ?4
          WHERE id = ?1",
        params![
            id,
            status.as_str(),
            archived_at.map(datetime_string),
            now_string(),
        ],
    )?;
    Ok(())
}

pub fn touch_schedule(conn: &Connection, id: i64) -> SqlResult<()> {
    conn.execute(
        "UPDATE schedule_messages SET updated_at = ?2 WHERE id = ?1",
        params![id, now_string()],
    )?;
    Ok(())
}

pub fn set_week_offset(conn: &Connection, id: i64, offset: i64) -> SqlResult<()> {
    conn.execute(
        "UPDATE schedule_messages
            SET week_offset = ?2, updated_at = ?3
          WHERE id = ?1",
        params![id, offset, now_string()],
    )?;
    Ok(())
}

pub fn list_schedule_holidays(conn: &Connection, schedule_id: i64) -> SqlResult<Vec<NaiveDate>> {
    let mut stmt = conn.prepare(
        "SELECT date FROM schedule_holidays
          WHERE schedule_id = ?1
          ORDER BY date",
    )?;
    let rows = stmt.query_map([schedule_id], |row| {
        let value: String = row.get(0)?;
        Ok(parse_date(&value))
    })?;
    rows.filter_map(|row| match row {
        Ok(Some(date)) => Some(Ok(date)),
        Ok(None) => None,
        Err(error) => Some(Err(error)),
    })
    .collect()
}

pub fn list_schedule_holiday_entries(
    conn: &Connection,
    schedule_id: i64,
) -> SqlResult<Vec<(NaiveDate, String)>> {
    let mut stmt = conn.prepare(
        "SELECT date, reason FROM schedule_holidays
          WHERE schedule_id = ?1
          ORDER BY date",
    )?;
    let rows = stmt.query_map([schedule_id], |row| {
        let value: String = row.get(0)?;
        let reason: String = row.get(1)?;
        Ok((parse_date(&value), reason))
    })?;
    rows.filter_map(|row| match row {
        Ok((Some(date), reason)) => Some(Ok((date, reason))),
        Ok((None, _)) => None,
        Err(error) => Some(Err(error)),
    })
    .collect()
}

pub fn insert_schedule_holiday(
    conn: &Connection,
    schedule_id: i64,
    date: NaiveDate,
    reason: &str,
) -> SqlResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO schedule_holidays
            (schedule_id, date, reason, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![schedule_id, date_string(date), reason, now_string()],
    )?;
    Ok(())
}

pub fn delete_schedule_holiday(
    conn: &Connection,
    schedule_id: i64,
    date: NaiveDate,
) -> SqlResult<usize> {
    conn.execute(
        "DELETE FROM schedule_holidays WHERE schedule_id = ?1 AND date = ?2",
        params![schedule_id, date_string(date)],
    )
}

pub fn get_items(conn: &Connection, schedule_id: i64) -> SqlResult<Vec<Item>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM presentation_items
          WHERE schedule_id = ?1
          ORDER BY position, id",
    )?;
    let rows = stmt.query_map([schedule_id], map_item)?;
    rows.collect()
}

pub fn get_item(conn: &Connection, id: i64) -> SqlResult<Option<Item>> {
    conn.query_row(
        "SELECT * FROM presentation_items WHERE id = ?1",
        [id],
        map_item,
    )
    .optional()
}

pub fn current_item(conn: &Connection, schedule_id: i64) -> SqlResult<Option<Item>> {
    conn.query_row(
        "SELECT * FROM presentation_items
          WHERE schedule_id = ?1 AND status = 'pending'
          ORDER BY position, id
          LIMIT 1",
        [schedule_id],
        map_item,
    )
    .optional()
}

pub fn next_position(conn: &Connection, schedule_id: i64) -> SqlResult<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM presentation_items WHERE schedule_id = ?1",
        [schedule_id],
        |row| row.get(0),
    )
}

pub fn insert_item(
    conn: &Connection,
    schedule_id: i64,
    position: i64,
    who: &str,
    theme: &str,
    source: ItemSource,
) -> SqlResult<i64> {
    let now = now_string();
    conn.execute(
        "INSERT INTO presentation_items
            (schedule_id, position, who, theme, scheduled_date, status, source,
             created_at, updated_at, done_at, archived_at)
         VALUES (?1, ?2, ?3, ?4, NULL, 'pending', ?5, ?6, ?6, NULL, NULL)",
        params![schedule_id, position, who, theme, source.as_str(), now,],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn update_item_date(conn: &Connection, id: i64, date: NaiveDate) -> SqlResult<()> {
    conn.execute(
        "UPDATE presentation_items SET scheduled_date = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, date_string(date), now_string()],
    )?;
    Ok(())
}

pub fn update_item_position(conn: &Connection, id: i64, position: i64) -> SqlResult<()> {
    conn.execute(
        "UPDATE presentation_items SET position = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, position, now_string()],
    )?;
    Ok(())
}

pub fn shift_positions_from(
    conn: &Connection,
    schedule_id: i64,
    from_position: i64,
) -> SqlResult<()> {
    conn.execute(
        "UPDATE presentation_items
            SET position = position + 1, updated_at = ?3
          WHERE schedule_id = ?1 AND status != 'archived' AND position >= ?2",
        params![schedule_id, from_position, now_string()],
    )?;
    Ok(())
}

pub fn set_item_status(
    conn: &Connection,
    id: i64,
    status: ItemStatus,
    done_at: Option<DateTime<Utc>>,
    archived_at: Option<DateTime<Utc>>,
) -> SqlResult<()> {
    conn.execute(
        "UPDATE presentation_items
            SET status = ?2, done_at = ?3, archived_at = ?4, updated_at = ?5
          WHERE id = ?1",
        params![
            id,
            status.as_str(),
            done_at.map(datetime_string),
            archived_at.map(datetime_string),
            now_string(),
        ],
    )?;
    Ok(())
}

pub fn mark_advanced(conn: &Connection, id: i64, done_at: DateTime<Utc>) -> SqlResult<usize> {
    conn.execute(
        "UPDATE presentation_items
            SET status = 'done', done_at = ?2, updated_at = ?2
          WHERE id = ?1 AND status = 'pending'",
        params![id, datetime_string(done_at)],
    )
}

pub fn mark_done_at(
    conn: &Connection,
    id: i64,
    date: NaiveDate,
    done_at: DateTime<Utc>,
) -> SqlResult<usize> {
    conn.execute(
        "UPDATE presentation_items
            SET status = 'done',
                scheduled_date = ?2,
                done_at = ?3,
                updated_at = ?3
          WHERE id = ?1 AND status = 'pending'",
        params![id, date_string(date), datetime_string(done_at)],
    )
}

pub fn undo_done(conn: &Connection, id: i64) -> SqlResult<usize> {
    conn.execute(
        "UPDATE presentation_items
            SET status = 'pending',
                done_at = NULL,
                updated_at = ?2
          WHERE id = ?1 AND status = 'done'",
        params![id, now_string()],
    )
}

pub fn insert_transition(
    conn: &Connection,
    schedule_id: i64,
    item_id: Option<i64>,
    action: &str,
    detail: &str,
    actor_id: Option<i64>,
) -> SqlResult<()> {
    conn.execute(
        "INSERT INTO transition_log
            (schedule_id, item_id, action, detail, actor_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![schedule_id, item_id, action, detail, actor_id, now_string()],
    )?;
    Ok(())
}

/// `None` means no row exists (fall back to environment); `Some(None)` means
/// the guild explicitly disabled logging.
pub fn get_guild_log_channel(conn: &Connection, guild_id: i64) -> SqlResult<Option<Option<i64>>> {
    conn.query_row(
        "SELECT log_channel_id FROM guild_config WHERE guild_id = ?1",
        [guild_id],
        |row| row.get(0),
    )
    .optional()
}

pub fn set_guild_log_channel(
    conn: &Connection,
    guild_id: i64,
    channel_id: Option<i64>,
) -> SqlResult<()> {
    conn.execute(
        "INSERT INTO guild_config (guild_id, log_channel_id, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(guild_id) DO UPDATE SET
            log_channel_id = excluded.log_channel_id,
            updated_at = excluded.updated_at",
        params![guild_id, channel_id, now_string()],
    )?;
    Ok(())
}

pub fn list_active_schedules(conn: &Connection) -> SqlResult<Vec<Schedule>> {
    let mut stmt =
        conn.prepare("SELECT * FROM schedule_messages WHERE status = 'active' ORDER BY id")?;
    let rows = stmt.query_map([], map_schedule)?;
    rows.collect()
}

pub fn insert_item_mentions(conn: &Connection, item_id: i64, user_ids: &[i64]) -> SqlResult<()> {
    let now = now_string();
    for user_id in user_ids {
        conn.execute(
            "INSERT OR IGNORE INTO presentation_mentions
                (item_id, user_id, muted, created_at, updated_at)
             VALUES (?1, ?2, 0, ?3, ?3)",
            params![item_id, user_id, now],
        )?;
    }
    Ok(())
}

pub fn get_item_mentions(conn: &Connection, item_id: i64) -> SqlResult<Vec<Mention>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, muted FROM presentation_mentions
          WHERE item_id = ?1
          ORDER BY user_id",
    )?;
    let rows = stmt.query_map([item_id], |row| {
        Ok(Mention {
            user_id: row.get(0)?,
            muted: row.get::<_, i64>(1)? != 0,
        })
    })?;
    rows.collect()
}

pub fn toggle_item_mute(conn: &Connection, item_id: i64, user_id: i64) -> SqlResult<Option<bool>> {
    let current: Option<i64> = conn
        .query_row(
            "SELECT muted FROM presentation_mentions WHERE item_id = ?1 AND user_id = ?2",
            params![item_id, user_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(current) = current else {
        return Ok(None);
    };
    let muted = current == 0;
    conn.execute(
        "UPDATE presentation_mentions
            SET muted = ?3, updated_at = ?4
          WHERE item_id = ?1 AND user_id = ?2",
        params![item_id, user_id, if muted { 1 } else { 0 }, now_string()],
    )?;
    Ok(Some(muted))
}

pub fn reminder_delivered(conn: &Connection, item_id: i64, kind: &str) -> SqlResult<bool> {
    conn.query_row(
        "SELECT 1 FROM reminder_deliveries WHERE item_id = ?1 AND kind = ?2",
        params![item_id, kind],
        |_| Ok(true),
    )
    .optional()
    .map(|value| value.unwrap_or(false))
}

pub fn mark_reminder_delivered(conn: &Connection, item_id: i64, kind: &str) -> SqlResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO reminder_deliveries (item_id, kind, sent_at)
         VALUES (?1, ?2, ?3)",
        params![item_id, kind, now_string()],
    )?;
    Ok(())
}

pub fn clear_reminder_deliveries(conn: &Connection, item_id: i64) -> SqlResult<()> {
    conn.execute(
        "DELETE FROM reminder_deliveries WHERE item_id = ?1",
        [item_id],
    )?;
    Ok(())
}
