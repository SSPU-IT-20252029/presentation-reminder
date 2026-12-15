use poise::serenity_prelude as serenity;

use crate::data::Data;
use crate::db::queries as q;
use crate::discord::{audit, sync_schedule};
use crate::domain::schedule as domain_schedule;
use crate::error::BotError;

type Error = BotError;

pub async fn handle(
    framework: poise::FrameworkContext<'_, Data, Error>,
    component: &serenity::ComponentInteraction,
) -> Result<(), Error> {
    let http = &framework.serenity_context.http;
    let data = framework.user_data;

    let mut parts = component.data.custom_id.split(':');
    let action = parts.next().unwrap_or_default();

    if is_management_action(action) && !has_admin_access(&framework, component, data) {
        respond(
            component,
            http,
            "You do not have permission to manage schedules.",
        )
        .await?;
        return Ok(());
    }

    if action == "mute" {
        let item_id = parts.next().and_then(|value| value.parse::<i64>().ok());
        if parts.next().is_some() {
            return Ok(());
        }
        let Some(item_id) = item_id else {
            return Ok(());
        };
        return handle_mute(http, data, component, item_id).await;
    }

    if action == "shift" {
        let schedule_id = parts.next().and_then(|value| value.parse::<i64>().ok());
        let delta = parts.next().and_then(|value| value.parse::<i64>().ok());
        if parts.next().is_some() {
            return Ok(());
        }
        let (Some(schedule_id), Some(delta)) = (schedule_id, delta) else {
            return Ok(());
        };
        return handle_shift(http, data, component, schedule_id, delta).await;
    }

    let schedule_id = parts.next().and_then(|value| value.parse::<i64>().ok());
    let item_id = parts.next().and_then(|value| value.parse::<i64>().ok());

    let (Some(_schedule_id), Some(item_id)) = (schedule_id, item_id) else {
        return Ok(());
    };
    if parts.next().is_some() {
        return Ok(());
    }

    let actor = Some(component.user.id.get() as i64);

    let authorized = {
        let conn = data.pool.get()?;
        match q::get_schedule(&conn, _schedule_id)? {
            Some(schedule) => {
                let guild_ok =
                    component.guild_id.map(|id| id.get() as i64) == Some(schedule.guild_id);
                let item_ok = q::get_item(&conn, item_id)?
                    .map(|item| item.schedule_id == schedule.id)
                    .unwrap_or(false);
                guild_ok && item_ok
            }
            None => false,
        }
    };
    if !authorized {
        respond(component, http, "This button no longer matches a schedule.").await?;
        return Ok(());
    }

    defer(component, http).await?;

    let result = {
        let mut conn = data.pool.get()?;
        match action {
            "advance" => domain_schedule::advance(&mut conn, _schedule_id, item_id, actor),
            "nextdone" => {
                domain_schedule::mark_next_presented(&mut conn, _schedule_id, item_id, actor)
            }
            "undo" => domain_schedule::undo_last_done(&mut conn, _schedule_id, item_id, actor),
            "skip" => domain_schedule::skip(&mut conn, item_id, false, actor),
            _ => {
                reply(component, http, "Unknown button action.").await?;
                return Ok(());
            }
        }
    };

    match result {
        Ok(outcome) => {
            let mut message = success_message(&outcome);
            if let Err(error) = sync_schedule(http, &data.pool, outcome.schedule.id).await {
                tracing::error!(%error, "failed to sync schedule message after button");
                message.push_str(&format!(
                    "\nI could not update the schedule message: {error}"
                ));
            }
            audit::log_outcome(http, &data.pool, &data.config, &outcome, actor).await;
            reply(component, http, &message).await?;
        }
        Err(error) => {
            reply(component, http, &error.user_message()).await?;
        }
    }

    Ok(())
}

async fn handle_shift(
    http: &serenity::Http,
    data: &Data,
    component: &serenity::ComponentInteraction,
    schedule_id: i64,
    delta: i64,
) -> Result<(), Error> {
    let authorized = {
        let conn = data.pool.get()?;
        match q::get_schedule(&conn, schedule_id)? {
            Some(schedule) => {
                component.guild_id.map(|id| id.get() as i64) == Some(schedule.guild_id)
            }
            None => false,
        }
    };
    if !authorized {
        respond(component, http, "This button no longer matches a schedule.").await?;
        return Ok(());
    }

    defer(component, http).await?;

    let actor = Some(component.user.id.get() as i64);
    let result = {
        let mut conn = data.pool.get()?;
        domain_schedule::shift_weeks(&mut conn, schedule_id, delta, actor)
    };

    match result {
        Ok(outcome) => {
            let mut message = success_message(&outcome);
            if let Err(error) = sync_schedule(http, &data.pool, outcome.schedule.id).await {
                tracing::error!(%error, "failed to sync schedule message after week shift");
                message.push_str(&format!(
                    "\nI could not update the schedule message: {error}"
                ));
            }
            audit::log_outcome(http, &data.pool, &data.config, &outcome, actor).await;
            reply(component, http, &message).await?;
        }
        Err(error) => {
            reply(component, http, &error.user_message()).await?;
        }
    }

    Ok(())
}

async fn handle_mute(
    http: &serenity::Http,
    data: &Data,
    component: &serenity::ComponentInteraction,
    item_id: i64,
) -> Result<(), Error> {
    let user_id = component.user.id.get() as i64;
    let state = {
        let conn = data.pool.get()?;
        q::toggle_item_mute(&conn, item_id, user_id)?
    };

    let Some(muted) = state else {
        respond_visible(
            component,
            http,
            "You are not listed as a presenter for that presentation.",
        )
        .await?;
        return Ok(());
    };

    let (label, style) = if muted {
        ("Unmute this presentation", serenity::ButtonStyle::Success)
    } else {
        ("Mute this presentation", serenity::ButtonStyle::Secondary)
    };
    let row = serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("mute:{item_id}"))
            .label(label)
            .style(style),
    ]);
    if let Err(error) = component
        .channel_id
        .edit_message(
            http,
            component.message.id,
            serenity::EditMessage::new().components(vec![row]),
        )
        .await
    {
        tracing::warn!(%error, item_id, "could not update mute button");
    }

    let text = if muted {
        "Muted reminders for this presentation."
    } else {
        "Unmuted reminders for this presentation."
    };
    respond_visible(component, http, text).await?;
    Ok(())
}

async fn respond_visible(
    component: &serenity::ComponentInteraction,
    http: &serenity::Http,
    content: &str,
) -> Result<(), Error> {
    component
        .create_response(
            http,
            serenity::CreateInteractionResponse::Message(
                serenity::CreateInteractionResponseMessage::new().content(content),
            ),
        )
        .await?;
    Ok(())
}

async fn respond(
    component: &serenity::ComponentInteraction,
    http: &serenity::Http,
    content: &str,
) -> Result<(), Error> {
    component
        .create_response(
            http,
            serenity::CreateInteractionResponse::Message(
                serenity::CreateInteractionResponseMessage::new()
                    .content(content)
                    .ephemeral(true),
            ),
        )
        .await?;
    Ok(())
}

async fn defer(
    component: &serenity::ComponentInteraction,
    http: &serenity::Http,
) -> Result<(), Error> {
    component
        .create_response(
            http,
            serenity::CreateInteractionResponse::Defer(
                serenity::CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await?;
    Ok(())
}

async fn reply(
    component: &serenity::ComponentInteraction,
    http: &serenity::Http,
    content: &str,
) -> Result<(), Error> {
    component
        .create_followup(
            http,
            serenity::CreateInteractionResponseFollowup::new()
                .content(content)
                .ephemeral(true),
        )
        .await?;
    Ok(())
}

fn is_management_action(action: &str) -> bool {
    matches!(action, "advance" | "nextdone" | "undo" | "skip" | "shift")
}

fn has_admin_access(
    framework: &poise::FrameworkContext<'_, Data, Error>,
    component: &serenity::ComponentInteraction,
    data: &Data,
) -> bool {
    if data.config.is_admin_user(component.user.id.get()) {
        return true;
    }

    component
        .guild_id
        .and_then(|guild_id| framework.serenity_context.cache.guild(guild_id))
        .is_some_and(|guild| guild.owner_id == component.user.id)
}

fn success_message(outcome: &domain_schedule::Outcome) -> String {
    match &outcome.next {
        Some(next) => match next.scheduled_date {
            Some(date) => format!("{}. Up next: {} on {}.", outcome.detail, next.who, date),
            None => format!("{}. Up next: {}.", outcome.detail, next.who),
        },
        None => format!("{}. The queue is now empty.", outcome.detail),
    }
}
