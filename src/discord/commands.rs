use chrono::{NaiveDate, NaiveTime};
use poise::serenity_prelude as serenity;

use crate::data::Data;
use crate::db::models::{Item, ItemSource, Schedule};
use crate::db::queries as q;
use crate::discord::render::{escape_markdown, truncate_chars};
use crate::discord::{audit, sync_schedule};
use crate::domain::{csv_import, schedule as domain_schedule};
use crate::error::{BotError, DomainError};

pub type Error = BotError;
pub type Context<'a> = poise::Context<'a, Data, Error>;

#[poise::command(
    slash_command,
    subcommands(
        "create",
        "import",
        "show",
        "list",
        "schedule_remove",
        "schedule_restore",
        "holiday"
    )
)]
/// Manage presentation schedules.
pub async fn schedule(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[poise::command(slash_command)]
#[allow(clippy::too_many_arguments)]
/// Create a schedule and post it to a channel.
pub async fn create(
    ctx: Context<'_>,
    #[description = "Channel to post the schedule in"] channel: serenity::GuildChannel,
    #[description = "Schedule title"] title: String,
    #[description = "Recurring class day"] class_day: ClassDay,
    #[description = "First class date (YYYY-MM-DD)"] start_date: String,
    #[description = "Class start time in HH:MM 24-hour form (default 08:00)"] start_time: Option<
        String,
    >,
    #[description = "IANA timezone for reminder times (default UTC), e.g. Europe/Berlin"]
    timezone: Option<String>,
    #[description = "Optional CSV file with who;theme;discord_ids rows"] file: Option<
        serenity::Attachment,
    >,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild_id = guild_id(ctx)?;
    if channel.guild_id.get() as i64 != guild_id {
        return Err(
            DomainError::InvalidInput("channel must belong to this server".to_string()).into(),
        );
    }
    let weekday = class_day.iso_weekday();
    let start = parse_date(&start_date)?;
    let class_time = match start_time {
        Some(value) => parse_time(&value)?,
        None => NaiveTime::from_hms_opt(8, 0, 0).expect("08:00 is valid"),
    };
    let timezone = timezone.unwrap_or_else(|| "UTC".to_string());
    let timezone = timezone.trim().to_string();
    if timezone.parse::<chrono_tz::Tz>().is_err() {
        return Err(DomainError::InvalidInput(format!(
            "unknown timezone {timezone:?}; use an IANA name such as Europe/Berlin"
        ))
        .into());
    }

    ctx.defer_ephemeral().await?;

    let entries = match file {
        Some(file) => {
            let bytes = file.download().await?;
            csv_import::parse(&bytes)?
                .into_iter()
                .map(|entry| (entry.who, entry.theme, entry.discord_ids))
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        domain_schedule::create(
            &mut conn,
            domain_schedule::NewSchedule {
                guild_id,
                channel_id: channel.id.get() as i64,
                title: &title,
                class_weekday: weekday,
                timezone: &timezone,
                class_time,
                start_date: start,
                log_channel_id: None,
            },
            actor,
        )?
    };
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;

    if !entries.is_empty() {
        let imported = {
            let mut conn = ctx.data().pool.get()?;
            domain_schedule::append_items(
                &mut conn,
                outcome.schedule.id,
                &entries,
                ItemSource::Csv,
                actor,
            )?
        };
        audit::log_outcome(
            ctx.http(),
            &ctx.data().pool,
            &ctx.data().config,
            &imported,
            actor,
        )
        .await;
    }

    sync_schedule(ctx.http(), &ctx.data().pool, outcome.schedule.id).await?;

    ack(
        ctx,
        format!(
            "Created schedule #{} in <#{}>.",
            outcome.schedule.id,
            channel.id.get()
        ),
    )
    .await
}

#[poise::command(slash_command)]
/// Import presenters from a semicolon-delimited CSV file.
pub async fn import(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
    #[description = "CSV file with who;theme rows"] file: serenity::Attachment,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let bytes = file.download().await?;
    let entries = csv_import::parse(&bytes)?
        .into_iter()
        .map(|entry| (entry.who, entry.theme, entry.discord_ids))
        .collect::<Vec<_>>();

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        domain_schedule::append_items(&mut conn, schedule_id, &entries, ItemSource::Csv, actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, schedule_id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;

    ack(
        ctx,
        format!(
            "Imported {} entries into schedule #{}.",
            entries.len(),
            schedule_id
        ),
    )
    .await
}

#[poise::command(slash_command)]
/// Refresh and re-render a schedule message.
pub async fn show(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
) -> Result<(), Error> {
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let archived = {
        let conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        let schedule =
            q::get_schedule(&conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
        schedule.status == crate::db::models::ScheduleStatus::Archived
    };
    if archived {
        return Err(DomainError::Archived.into());
    }

    {
        let conn = ctx.data().pool.get()?;
        domain_schedule::recompute_dates(&conn, schedule_id)?;
    }

    sync_schedule(ctx.http(), &ctx.data().pool, schedule_id).await?;
    ack(ctx, format!("Refreshed schedule #{schedule_id}.")).await
}

#[poise::command(slash_command)]
/// List active schedules in this server.
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = guild_id(ctx)?;
    let text = {
        let conn = ctx.data().pool.get()?;
        let schedules = q::list_schedules(&conn, guild_id, false)?;
        if schedules.is_empty() {
            "No active schedules.".to_string()
        } else {
            let mut lines = vec!["Active schedules:".to_string()];
            for schedule in schedules {
                let next = q::current_item(&conn, schedule.id)?
                    .map(|item| match item.scheduled_date {
                        Some(date) => format!("{} on {date}", item.who),
                        None => item.who,
                    })
                    .unwrap_or_else(|| "empty".to_string());
                lines.push(format!(
                    "#{} - {} - <#{}> - up next: {}",
                    schedule.id, schedule.title, schedule.channel_id, next
                ));
            }
            lines.join("\n")
        }
    };

    ack(ctx, text).await
}

#[poise::command(slash_command, rename = "remove")]
/// Remove (soft-delete) a schedule and delete its message.
pub async fn schedule_remove(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        domain_schedule::remove_schedule(&mut conn, schedule_id, actor)?
    };

    let mut deleted = false;
    if let Some(message_id) = outcome.schedule.message_id {
        let channel = serenity::ChannelId::new(outcome.schedule.channel_id as u64);
        match channel
            .delete_message(&ctx.http(), serenity::MessageId::new(message_id as u64))
            .await
        {
            Ok(()) => deleted = true,
            Err(error) => tracing::warn!(%error, "could not delete schedule message"),
        }
    }
    if deleted {
        let conn = ctx.data().pool.get()?;
        q::clear_message_id(&conn, outcome.schedule.id)?;
    }

    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(
        ctx,
        format!("Removed schedule #{schedule_id}. Use restore to bring it back."),
    )
    .await
}

#[poise::command(slash_command, rename = "restore")]
/// Restore a removed schedule and re-post its message.
pub async fn schedule_restore(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        domain_schedule::restore_schedule(&mut conn, schedule_id, actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, schedule_id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, format!("Restored schedule #{schedule_id}.")).await
}

#[poise::command(
    slash_command,
    subcommands("holiday_add", "holiday_remove", "holiday_list")
)]
/// Manage additional no-school days for a schedule.
pub async fn holiday(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[poise::command(slash_command, rename = "add")]
/// Mark one date, or a whole range, as a no-school day.
pub async fn holiday_add(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
    #[description = "First no-school date (YYYY-MM-DD)"] date: String,
    #[description = "Last no-school date (YYYY-MM-DD); omit for a single day"] end_date: Option<
        String,
    >,
    #[description = "Optional label, e.g. jarní prázdniny"] reason: Option<String>,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    let start = parse_date(&date)?;
    let end = match end_date {
        Some(value) => Some(parse_date(&value)?),
        None => None,
    };
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        domain_schedule::add_holidays(
            &mut conn,
            schedule_id,
            start,
            end,
            reason.as_deref().unwrap_or(""),
            actor,
        )?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, schedule_id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, outcome.detail.clone()).await
}

#[poise::command(slash_command, rename = "remove")]
/// Remove a date from a schedule's custom no-school days.
pub async fn holiday_remove(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
    #[description = "No-school date to remove (YYYY-MM-DD)"] date: String,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    let date = parse_date(&date)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        domain_schedule::remove_holiday(&mut conn, schedule_id, date, actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, schedule_id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, outcome.detail.clone()).await
}

#[poise::command(slash_command, rename = "list")]
/// List a schedule's custom no-school days.
pub async fn holiday_list(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
) -> Result<(), Error> {
    let guild = guild_id(ctx)?;

    let text = {
        let conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        let entries = q::list_schedule_holiday_entries(&conn, schedule_id)?;
        if entries.is_empty() {
            format!("Schedule #{schedule_id} has no custom no-school days.")
        } else {
            let mut lines = vec![format!(
                "Custom no-school days for schedule #{schedule_id}:"
            )];
            for (date, reason) in entries.iter().take(50) {
                if reason.trim().is_empty() {
                    lines.push(format!("• {date}"));
                } else {
                    lines.push(format!("• {date} — {reason}"));
                }
            }
            if entries.len() > 50 {
                lines.push(format!("+{} more", entries.len() - 50));
            }
            lines.join("\n")
        }
    };

    ack(ctx, text).await
}

#[poise::command(
    slash_command,
    subcommands(
        "item_list",
        "item_add",
        "item_remove",
        "item_restore",
        "item_skip",
        "item_reschedule"
    )
)]
/// Manage individual presentation items.
pub async fn item(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

const ITEM_LIST_BUDGET: usize = 1900;

#[poise::command(slash_command, rename = "list")]
/// List a schedule's items with their IDs, dates, and statuses.
pub async fn item_list(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
) -> Result<(), Error> {
    let guild = guild_id(ctx)?;

    let text = {
        let conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        let schedule = q::get_schedule(&conn, schedule_id)?.ok_or_else(|| {
            DomainError::InvalidInput(format!("schedule #{schedule_id} does not exist"))
        })?;
        let items = q::get_items(&conn, schedule_id)?;
        format_item_list(&schedule, &items)
    };

    ack(ctx, text).await
}

fn format_item_list(schedule: &Schedule, items: &[Item]) -> String {
    if items.is_empty() {
        return format!("Schedule #{} has no presentation items.", schedule.id);
    }

    let title = truncate_chars(escape_markdown(schedule.title.trim()), 96);
    let header = if title.is_empty() {
        format!("Items for schedule #{}:", schedule.id)
    } else {
        format!("Items for schedule #{} — {title}:", schedule.id)
    };
    let mut lines = vec![header];
    let mut used = lines[0].chars().count();
    let mut omitted = 0;

    for (index, item) in items.iter().enumerate() {
        let date = item
            .scheduled_date
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "TBD".to_string());
        let who = truncate_chars(escape_markdown(item.who.trim()), 80);
        let theme = item.theme.trim();
        let theme = if theme.is_empty() {
            String::new()
        } else {
            format!(" — {}", truncate_chars(escape_markdown(theme), 80))
        };
        let line = format!(
            "#{} · {} · {} · {}{}",
            item.id,
            item.status.as_str(),
            date,
            who,
            theme
        );
        let line_len = line.chars().count();
        if used + 1 + line_len > ITEM_LIST_BUDGET {
            omitted = items.len() - index;
            break;
        }
        used += 1 + line_len;
        lines.push(line);
    }

    if omitted > 0 {
        lines.push(format!("… +{omitted} more"));
    }
    lines.join("\n")
}

#[poise::command(slash_command, rename = "add")]
/// Append a presenter to a schedule.
pub async fn item_add(
    ctx: Context<'_>,
    #[description = "Schedule ID"] schedule_id: i64,
    #[description = "Presenter name(s), e.g. Alice & Bob"] who: String,
    #[description = "Presentation theme"] theme: Option<String>,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_schedule_in_guild(&conn, schedule_id, guild)?;
        domain_schedule::add_item(
            &mut conn,
            schedule_id,
            &who,
            theme.as_deref().unwrap_or(""),
            actor,
        )?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, schedule_id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, format!("Added {who} to schedule #{schedule_id}.")).await
}

#[poise::command(slash_command, rename = "remove")]
/// Remove (soft-delete) a presentation item.
pub async fn item_remove(
    ctx: Context<'_>,
    #[description = "Presentation item ID"] item_id: i64,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_item_in_guild(&conn, item_id, guild)?;
        domain_schedule::remove_item(&mut conn, item_id, actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, outcome.schedule.id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, format!("Removed presentation item #{item_id}.")).await
}

#[poise::command(slash_command, rename = "restore")]
/// Restore a removed presentation item.
pub async fn item_restore(
    ctx: Context<'_>,
    #[description = "Presentation item ID"] item_id: i64,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_item_in_guild(&conn, item_id, guild)?;
        domain_schedule::restore_item(&mut conn, item_id, actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, outcome.schedule.id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, format!("Restored presentation item #{item_id}.")).await
}

#[poise::command(slash_command, rename = "skip")]
/// Skip a presenter permanently or optionally move them to the end of the queue.
pub async fn item_skip(
    ctx: Context<'_>,
    #[description = "Presentation item ID"] item_id: i64,
    #[description = "Move the presenter to the end of the queue (default false)"]
    move_to_end: Option<bool>,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_item_in_guild(&conn, item_id, guild)?;
        domain_schedule::skip(&mut conn, item_id, move_to_end.unwrap_or(false), actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, outcome.schedule.id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, outcome.detail.clone()).await
}

#[poise::command(slash_command, rename = "reschedule")]
/// Move a pending presenter to another assigned class date.
pub async fn item_reschedule(
    ctx: Context<'_>,
    #[description = "Presentation item ID"] item_id: i64,
    #[description = "Target class date (YYYY-MM-DD)"] date: String,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    let target = parse_date(&date)?;
    ctx.defer_ephemeral().await?;

    let actor = actor_id(ctx);
    let outcome = {
        let mut conn = ctx.data().pool.get()?;
        ensure_item_in_guild(&conn, item_id, guild)?;
        domain_schedule::reschedule(&mut conn, item_id, target, actor)?
    };

    sync_schedule(ctx.http(), &ctx.data().pool, outcome.schedule.id).await?;
    audit::log_outcome(
        ctx.http(),
        &ctx.data().pool,
        &ctx.data().config,
        &outcome,
        actor,
    )
    .await;
    ack(ctx, outcome.detail.clone()).await
}

#[poise::command(slash_command, subcommands("log_channel"))]
/// Configure bot behavior for this server.
pub async fn config(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[poise::command(slash_command)]
/// Set (or clear) the channel used for queue transition logs.
pub async fn log_channel(
    ctx: Context<'_>,
    #[description = "Log channel; omit to disable logging"] channel: Option<serenity::GuildChannel>,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild_id = guild_id(ctx)?;
    let channel_id = match channel {
        Some(channel) => {
            if channel.guild_id.get() as i64 != guild_id {
                return Err(DomainError::InvalidInput(
                    "log channel must belong to this server".to_string(),
                )
                .into());
            }
            Some(channel.id.get() as i64)
        }
        None => None,
    };

    {
        let conn = ctx.data().pool.get()?;
        q::set_guild_log_channel(&conn, guild_id, channel_id)?;
    }

    let text = match channel_id {
        Some(channel_id) => format!("Audit logging set to <#{channel_id}>."),
        None => "Audit logging disabled for this server.".to_string(),
    };
    ack(ctx, text).await
}

#[poise::command(slash_command, subcommands("test_ping", "test_dm"))]
/// Test reminder delivery.
pub async fn test(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[poise::command(slash_command, rename = "ping")]
/// Send the channel reminder ping for a presentation item.
pub async fn test_ping(
    ctx: Context<'_>,
    #[description = "Presentation item ID"] item_id: i64,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    {
        let conn = ctx.data().pool.get()?;
        ensure_item_in_guild(&conn, item_id, guild)?;
    }
    ctx.defer_ephemeral().await?;

    let sent = crate::discord::reminders::test_ping(ctx.http(), &ctx.data().pool, item_id).await?;
    let text = if sent == 0 {
        "No unmuted presenters with Discord IDs are attached to that item.".to_string()
    } else {
        format!("Sent a channel reminder mentioning {sent} presenter(s).")
    };
    ack(ctx, text).await
}

#[poise::command(slash_command, rename = "dm")]
/// Send a reminder DM to each presenter of a presentation item.
pub async fn test_dm(
    ctx: Context<'_>,
    #[description = "Presentation item ID"] item_id: i64,
) -> Result<(), Error> {
    ensure_admin(ctx).await?;
    let guild = guild_id(ctx)?;
    {
        let conn = ctx.data().pool.get()?;
        ensure_item_in_guild(&conn, item_id, guild)?;
    }
    ctx.defer_ephemeral().await?;

    let (sent, failed) =
        crate::discord::reminders::test_dm(ctx.http(), &ctx.data().pool, item_id).await?;
    let text = if sent == 0 && failed == 0 {
        "No unmuted presenters with Discord IDs are attached to that item.".to_string()
    } else {
        format!("Sent {sent} reminder DM(s); {failed} failed.")
    };
    ack(ctx, text).await
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum ClassDay {
    #[name = "Monday"]
    Monday,
    #[name = "Tuesday"]
    Tuesday,
    #[name = "Wednesday"]
    Wednesday,
    #[name = "Thursday"]
    Thursday,
    #[name = "Friday"]
    Friday,
    #[name = "Saturday"]
    Saturday,
    #[name = "Sunday"]
    Sunday,
}

impl ClassDay {
    fn iso_weekday(self) -> u32 {
        match self {
            Self::Monday => 1,
            Self::Tuesday => 2,
            Self::Wednesday => 3,
            Self::Thursday => 4,
            Self::Friday => 5,
            Self::Saturday => 6,
            Self::Sunday => 7,
        }
    }
}

fn ensure_schedule_in_guild(
    conn: &rusqlite::Connection,
    schedule_id: i64,
    guild_id: i64,
) -> Result<(), DomainError> {
    let schedule = q::get_schedule(conn, schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    if schedule.guild_id != guild_id {
        return Err(DomainError::NotFound("schedule"));
    }
    Ok(())
}

fn ensure_item_in_guild(
    conn: &rusqlite::Connection,
    item_id: i64,
    guild_id: i64,
) -> Result<(), DomainError> {
    let item = q::get_item(conn, item_id)?.ok_or(DomainError::NotFound("presentation item"))?;
    let schedule =
        q::get_schedule(conn, item.schedule_id)?.ok_or(DomainError::NotFound("schedule"))?;
    if schedule.guild_id != guild_id {
        return Err(DomainError::NotFound("presentation item"));
    }
    Ok(())
}

fn parse_date(value: &str) -> Result<NaiveDate, DomainError> {
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
        .map_err(|_| DomainError::InvalidDate(format!("expected YYYY-MM-DD, got {value:?}")))
}

fn parse_time(value: &str) -> Result<NaiveTime, DomainError> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M").map_err(|_| {
        DomainError::InvalidInput(format!("expected a 24-hour time HH:MM, got {value:?}"))
    })
}

fn guild_id(ctx: Context<'_>) -> Result<i64, DomainError> {
    ctx.guild_id()
        .map(|guild_id| guild_id.get() as i64)
        .ok_or_else(|| {
            DomainError::InvalidInput("this command must be used in a server".to_string())
        })
}

fn actor_id(ctx: Context<'_>) -> Option<i64> {
    Some(ctx.author().id.get() as i64)
}

async fn ensure_admin(ctx: Context<'_>) -> Result<(), DomainError> {
    let Some(role_id) = ctx.data().config.admin_role_id else {
        return Ok(());
    };

    if let Some(guild) = ctx.guild()
        && guild.owner_id == ctx.author().id
    {
        return Ok(());
    }

    if let Some(member) = ctx.author_member().await
        && member.roles.iter().any(|role| role.get() == role_id)
    {
        return Ok(());
    }

    Err(DomainError::InvalidInput(
        "you do not have permission to manage schedules".to_string(),
    ))
}

async fn ack(ctx: Context<'_>, text: impl Into<String>) -> Result<(), Error> {
    ctx.send(poise::CreateReply::default().ephemeral(true).content(text))
        .await?;
    Ok(())
}
