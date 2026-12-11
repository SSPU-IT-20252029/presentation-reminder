use std::time::Duration;

use chrono::{LocalResult, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use poise::serenity_prelude as serenity;

use crate::db::Pool;
use crate::db::models::{Item, ItemStatus, Mention, Schedule, ScheduleStatus};
use crate::db::queries as q;
use crate::discord::render::{date_ts, escape_markdown, relative_ts, time_ts, truncate_chars};

const TICK_SECONDS: u64 = 60;
const REMINDER_HOUR: u32 = 7;
const REMINDER_MINUTE: u32 = 30;
const GRACE_SECONDS: i64 = 24 * 60 * 60;
const MAX_CHANNEL_MENTIONS: usize = 20;
const MAX_THEME_LEN: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderKind {
    Week,
    ThreeDays,
    Day,
    SameDay,
}

impl ReminderKind {
    const ALL: [Self; 4] = [Self::Week, Self::ThreeDays, Self::Day, Self::SameDay];

    fn key(self) -> &'static str {
        match self {
            Self::Week => "week",
            Self::ThreeDays => "three_days",
            Self::Day => "day",
            Self::SameDay => "same_day",
        }
    }

    fn offset_days(self) -> i64 {
        match self {
            Self::Week => 7,
            Self::ThreeDays => 3,
            Self::Day => 1,
            Self::SameDay => 0,
        }
    }

    fn phrase(self) -> &'static str {
        match self {
            Self::Week => "is in 1 week",
            Self::ThreeDays => "is in 3 days",
            Self::Day => "is tomorrow",
            Self::SameDay => "is today",
        }
    }
}

struct ReminderJob {
    schedule: Schedule,
    item: Item,
    mentions: Vec<Mention>,
    kind: ReminderKind,
}

pub async fn run(http: std::sync::Arc<serenity::Http>, pool: Pool) {
    let mut interval = tokio::time::interval(Duration::from_secs(TICK_SECONDS));
    loop {
        interval.tick().await;
        if let Err(error) = tick(&http, &pool).await {
            tracing::warn!(%error, "reminder tick failed");
        }
    }
}

async fn tick(http: &serenity::Http, pool: &Pool) -> anyhow::Result<()> {
    let jobs = {
        let conn = pool.get()?;
        collect_due(&conn, Utc::now())?
    };

    for job in jobs {
        let unmuted: Vec<i64> = job
            .mentions
            .iter()
            .filter(|mention| !mention.muted)
            .map(|mention| mention.user_id)
            .collect();

        if !unmuted.is_empty()
            && let Err(error) =
                send_channel_ping(http, &job.schedule, &job.item, job.kind, &unmuted).await
        {
            tracing::warn!(
                %error,
                schedule_id = job.schedule.id,
                item_id = job.item.id,
                "could not send channel reminder"
            );
        }

        for user_id in &unmuted {
            if let Err(error) = send_dm(http, &job.schedule, &job.item, job.kind, *user_id).await {
                tracing::warn!(
                    %error,
                    user_id,
                    item_id = job.item.id,
                    "could not send reminder DM"
                );
            }
        }

        if let Ok(conn) = pool.get()
            && let Err(error) = q::mark_reminder_delivered(&conn, job.item.id, job.kind.key())
        {
            tracing::warn!(
                %error,
                item_id = job.item.id,
                "could not record reminder delivery"
            );
        }
    }

    Ok(())
}

fn collect_due(
    conn: &rusqlite::Connection,
    now: chrono::DateTime<Utc>,
) -> anyhow::Result<Vec<ReminderJob>> {
    let mut jobs = Vec::new();

    for schedule in q::list_active_schedules(conn)? {
        let tz = parse_tz(&schedule.timezone);
        for item in q::get_items(conn, schedule.id)? {
            if item.status != ItemStatus::Pending {
                continue;
            }
            let Some(date) = item.scheduled_date else {
                continue;
            };
            for kind in ReminderKind::ALL {
                if q::reminder_delivered(conn, item.id, kind.key())? {
                    continue;
                }
                let Some(target) = reminder_instant(date, kind, tz) else {
                    continue;
                };
                if now.timestamp() < target || now.timestamp() >= target + GRACE_SECONDS {
                    continue;
                }
                let mentions = q::get_item_mentions(conn, item.id)?;
                jobs.push(ReminderJob {
                    schedule: schedule.clone(),
                    item: item.clone(),
                    mentions,
                    kind,
                });
            }
        }
    }

    Ok(jobs)
}

fn reminder_instant(date: NaiveDate, kind: ReminderKind, tz: Tz) -> Option<i64> {
    let reminder_date = date.checked_sub_signed(chrono::TimeDelta::days(kind.offset_days()))?;
    local_instant(reminder_date, REMINDER_HOUR, REMINDER_MINUTE, tz)
}

fn local_instant(date: NaiveDate, hour: u32, minute: u32, tz: Tz) -> Option<i64> {
    let naive = date.and_hms_opt(hour, minute, 0)?;
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.timestamp()),
        LocalResult::Ambiguous(earliest, _) => Some(earliest.timestamp()),
        LocalResult::None => None,
    }
}

fn parse_tz(value: &str) -> Tz {
    value.parse::<Tz>().unwrap_or(Tz::UTC)
}

pub async fn test_ping(http: &serenity::Http, pool: &Pool, item_id: i64) -> anyhow::Result<usize> {
    let (schedule, item, unmuted) = load_item_context(pool, item_id)?;
    if unmuted.is_empty() {
        return Ok(0);
    }
    let tz = parse_tz(&schedule.timezone);
    let content = test_ping_content(&schedule, &item, tz, &unmuted);
    send_channel_message(http, &schedule, &content, &unmuted).await?;
    Ok(unmuted.len().min(MAX_CHANNEL_MENTIONS))
}

pub async fn test_dm(
    http: &serenity::Http,
    pool: &Pool,
    item_id: i64,
) -> anyhow::Result<(usize, usize)> {
    let (schedule, item, unmuted) = load_item_context(pool, item_id)?;
    let tz = parse_tz(&schedule.timezone);
    let content = test_dm_content(&schedule, &item, tz);

    let mut sent = 0;
    let mut failed = 0;
    for user_id in unmuted {
        match send_dm_message(http, user_id, &content, item.id).await {
            Ok(()) => sent += 1,
            Err(error) => {
                failed += 1;
                tracing::warn!(%error, user_id, item_id = item.id, "test DM failed");
            }
        }
    }
    Ok((sent, failed))
}

fn load_item_context(pool: &Pool, item_id: i64) -> anyhow::Result<(Schedule, Item, Vec<i64>)> {
    let conn = pool.get()?;
    let item = q::get_item(&conn, item_id)?
        .ok_or_else(|| anyhow::anyhow!("presentation item not found"))?;
    let schedule = q::get_schedule(&conn, item.schedule_id)?
        .ok_or_else(|| anyhow::anyhow!("schedule not found"))?;
    if schedule.status != ScheduleStatus::Active {
        anyhow::bail!("that schedule is archived");
    }
    if item.status != ItemStatus::Pending {
        anyhow::bail!("that presentation item is not pending");
    }
    if item.scheduled_date.is_none() {
        anyhow::bail!("that presentation item has no scheduled date yet");
    }
    let unmuted = q::get_item_mentions(&conn, item_id)?
        .into_iter()
        .filter(|mention| !mention.muted)
        .map(|mention| mention.user_id)
        .collect();
    Ok((schedule, item, unmuted))
}

async fn send_channel_ping(
    http: &serenity::Http,
    schedule: &Schedule,
    item: &Item,
    kind: ReminderKind,
    user_ids: &[i64],
) -> Result<(), serenity::Error> {
    if user_ids.is_empty() {
        return Ok(());
    }
    let tz = parse_tz(&schedule.timezone);
    let content = ping_content(schedule, item, kind, tz, user_ids);
    send_channel_message(http, schedule, &content, user_ids).await
}

async fn send_channel_message(
    http: &serenity::Http,
    schedule: &Schedule,
    content: &str,
    user_ids: &[i64],
) -> Result<(), serenity::Error> {
    let mentioned = &user_ids[..user_ids.len().min(MAX_CHANNEL_MENTIONS)];
    let users: Vec<serenity::UserId> = mentioned
        .iter()
        .map(|id| serenity::UserId::new(*id as u64))
        .collect();
    let allowed = serenity::CreateAllowedMentions::new().users(users);
    let channel = serenity::ChannelId::new(schedule.channel_id as u64);
    channel
        .send_message(
            http,
            serenity::CreateMessage::new()
                .content(content)
                .allowed_mentions(allowed),
        )
        .await?;
    Ok(())
}

async fn send_dm(
    http: &serenity::Http,
    schedule: &Schedule,
    item: &Item,
    kind: ReminderKind,
    user_id: i64,
) -> Result<(), serenity::Error> {
    let tz = parse_tz(&schedule.timezone);
    let content = dm_content(schedule, item, kind, tz);
    send_dm_message(http, user_id, &content, item.id).await
}

async fn send_dm_message(
    http: &serenity::Http,
    user_id: i64,
    content: &str,
    item_id: i64,
) -> Result<(), serenity::Error> {
    let user = serenity::UserId::new(user_id as u64);
    let dm = user.create_dm_channel(http).await?;
    dm.send_message(
        http,
        serenity::CreateMessage::new()
            .content(content)
            .components(vec![mute_row(item_id)]),
    )
    .await?;
    Ok(())
}

pub(crate) fn mute_row(item_id: i64) -> serenity::CreateActionRow {
    serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("mute:{item_id}"))
            .label("Mute this presentation")
            .style(serenity::ButtonStyle::Secondary),
    ])
}

fn ping_content(
    schedule: &Schedule,
    item: &Item,
    kind: ReminderKind,
    tz: Tz,
    user_ids: &[i64],
) -> String {
    let mentioned = &user_ids[..user_ids.len().min(MAX_CHANNEL_MENTIONS)];
    let mentions = mentioned
        .iter()
        .map(|id| format!("<@{id}>"))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{mentions} {}", reminder_sentence(schedule, item, kind, tz))
}

fn test_ping_content(schedule: &Schedule, item: &Item, tz: Tz, user_ids: &[i64]) -> String {
    let mentioned = &user_ids[..user_ids.len().min(MAX_CHANNEL_MENTIONS)];
    let mentions = mentioned
        .iter()
        .map(|id| format!("<@{id}>"))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "{mentions} Test reminder: {}",
        presentation_sentence(schedule, item, tz)
    )
}

fn dm_content(schedule: &Schedule, item: &Item, kind: ReminderKind, tz: Tz) -> String {
    format!(
        "{}\n\nUse the button below to mute reminders for this presentation.",
        reminder_sentence(schedule, item, kind, tz)
    )
}

fn test_dm_content(schedule: &Schedule, item: &Item, tz: Tz) -> String {
    format!(
        "Test reminder: {}\n\nUse the button below to mute reminders for this presentation.",
        presentation_sentence(schedule, item, tz)
    )
}

fn reminder_sentence(schedule: &Schedule, item: &Item, kind: ReminderKind, tz: Tz) -> String {
    format!(
        "Reminder: **{}** presentation {} — {} · {} ({}){}",
        escape_markdown(schedule.title.trim()),
        kind.phrase(),
        item.scheduled_date
            .map(|date| date_ts(date, schedule.class_time, tz))
            .unwrap_or_default(),
        item.scheduled_date
            .map(|date| time_ts(date, schedule.class_time, tz))
            .unwrap_or_default(),
        item.scheduled_date
            .map(|date| relative_ts(date, schedule.class_time, tz))
            .unwrap_or_default(),
        theme_suffix(item)
    )
}

fn presentation_sentence(schedule: &Schedule, item: &Item, tz: Tz) -> String {
    format!(
        "**{}** presentation on {} · {} ({}){}",
        escape_markdown(schedule.title.trim()),
        item.scheduled_date
            .map(|date| date_ts(date, schedule.class_time, tz))
            .unwrap_or_default(),
        item.scheduled_date
            .map(|date| time_ts(date, schedule.class_time, tz))
            .unwrap_or_default(),
        item.scheduled_date
            .map(|date| relative_ts(date, schedule.class_time, tz))
            .unwrap_or_default(),
        theme_suffix(item)
    )
}

fn theme_suffix(item: &Item) -> String {
    let theme = item.theme.trim();
    if theme.is_empty() {
        String::new()
    } else {
        format!(
            "\nTheme: *{}*",
            truncate_chars(escape_markdown(theme), MAX_THEME_LEN)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn week_reminder_is_seven_days_before_at_0730() {
        let instant = reminder_instant(date(2026, 12, 18), ReminderKind::Week, Tz::UTC).unwrap();
        let expected = Utc
            .with_ymd_and_hms(2026, 12, 11, 7, 30, 0)
            .unwrap()
            .timestamp();

        assert_eq!(instant, expected);
    }

    #[test]
    fn reminder_offsets_cover_all_kinds() {
        let presentation = date(2026, 12, 18);
        let expected = [
            (ReminderKind::Week, 11),
            (ReminderKind::ThreeDays, 15),
            (ReminderKind::Day, 17),
            (ReminderKind::SameDay, 18),
        ];

        for (kind, day) in expected {
            let instant = reminder_instant(presentation, kind, Tz::UTC).unwrap();
            assert_eq!(
                instant,
                Utc.with_ymd_and_hms(2026, 12, day, 7, 30, 0)
                    .unwrap()
                    .timestamp()
            );
        }
    }

    #[test]
    fn reminder_uses_schedule_timezone() {
        let berlin: Tz = "Europe/Berlin".parse().unwrap();
        let instant = local_instant(date(2026, 12, 11), 7, 30, berlin).unwrap();
        let expected = Utc
            .with_ymd_and_hms(2026, 12, 11, 6, 30, 0)
            .unwrap()
            .timestamp();

        assert_eq!(instant, expected);
    }
}
