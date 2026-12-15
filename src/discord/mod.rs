pub mod audit;
pub mod commands;
pub mod components;
pub mod reminders;
pub mod render;

use poise::serenity_prelude as serenity;

use crate::db::models::{Item, Schedule};
use crate::discord::render::RenderedSchedule;

pub fn build_message(
    rendered: &RenderedSchedule,
) -> (serenity::CreateEmbed, Vec<serenity::CreateActionRow>) {
    let embed = serenity::CreateEmbed::new()
        .title(rendered.title.clone())
        .description(rendered.description.clone())
        .color(rendered.color);

    let mut buttons = Vec::new();
    if let Some(custom_id) = &rendered.advance_custom_id {
        buttons.push(
            serenity::CreateButton::new(custom_id.clone())
                .label(rendered.advance_label.clone())
                .style(serenity::ButtonStyle::Primary),
        );
    }
    if let Some(custom_id) = &rendered.next_presented_custom_id {
        buttons.push(
            serenity::CreateButton::new(custom_id.clone())
                .label("Next presented")
                .style(serenity::ButtonStyle::Secondary),
        );
    }
    if let Some(custom_id) = &rendered.skip_custom_id {
        buttons.push(
            serenity::CreateButton::new(custom_id.clone())
                .label("Skip")
                .style(serenity::ButtonStyle::Secondary),
        );
    }
    if let Some(custom_id) = &rendered.undo_custom_id {
        buttons.push(
            serenity::CreateButton::new(custom_id.clone())
                .label("Undo last")
                .style(serenity::ButtonStyle::Secondary),
        );
    }

    let mut week_buttons = Vec::new();
    if let Some(custom_id) = &rendered.prev_week_custom_id {
        week_buttons.push(
            serenity::CreateButton::new(custom_id.clone())
                .label("Previous week")
                .style(serenity::ButtonStyle::Secondary),
        );
    }
    if let Some(custom_id) = &rendered.next_week_custom_id {
        week_buttons.push(
            serenity::CreateButton::new(custom_id.clone())
                .label("Next week")
                .style(serenity::ButtonStyle::Secondary),
        );
    }

    let mut components = Vec::new();
    if !buttons.is_empty() {
        components.push(serenity::CreateActionRow::Buttons(buttons));
    }
    if !week_buttons.is_empty() {
        components.push(serenity::CreateActionRow::Buttons(week_buttons));
    }

    (embed, components)
}

pub async fn post_schedule(
    http: &serenity::Http,
    channel_id: i64,
    rendered: &RenderedSchedule,
) -> Result<u64, serenity::Error> {
    let channel = serenity::ChannelId::new(channel_id as u64);
    let (embed, components) = build_message(rendered);
    let message = channel
        .send_message(
            http,
            serenity::CreateMessage::new()
                .embed(embed)
                .components(components),
        )
        .await?;
    Ok(message.id.get())
}

pub async fn edit_schedule(
    http: &serenity::Http,
    schedule: &Schedule,
    rendered: &RenderedSchedule,
) -> Result<(), serenity::Error> {
    let Some(message_id) = schedule.message_id else {
        return Ok(());
    };

    let channel = serenity::ChannelId::new(schedule.channel_id as u64);
    let (embed, components) = build_message(rendered);
    channel
        .edit_message(
            http,
            serenity::MessageId::new(message_id as u64),
            serenity::EditMessage::new()
                .embed(embed)
                .components(components),
        )
        .await?;
    Ok(())
}

pub async fn sync_all_active(
    http: &serenity::Http,
    pool: &crate::db::Pool,
) -> Result<usize, crate::error::BotError> {
    let schedule_ids: Vec<i64> = {
        let conn = pool.get()?;
        crate::db::queries::list_active_schedules(&conn)?
            .into_iter()
            .map(|schedule| schedule.id)
            .collect()
    };

    let mut synced = 0;
    for schedule_id in schedule_ids {
        match sync_schedule(http, pool, schedule_id).await {
            Ok(()) => synced += 1,
            Err(error) => {
                tracing::warn!(%error, schedule_id, "could not refresh schedule on startup");
            }
        }
    }
    Ok(synced)
}

pub async fn sync_schedule(
    http: &serenity::Http,
    pool: &crate::db::Pool,
    schedule_id: i64,
) -> Result<(), crate::error::BotError> {
    let (schedule, items) = {
        let conn = pool.get()?;
        let schedule = crate::db::queries::get_schedule(&conn, schedule_id)?
            .ok_or(crate::error::DomainError::NotFound("schedule"))?;
        let items: Vec<Item> = crate::db::queries::get_items(&conn, schedule_id)?;
        (schedule, items)
    };

    let rendered = render::render_schedule(&schedule, &items);

    if schedule.message_id.is_some() {
        if let Err(error) = edit_schedule(http, &schedule, &rendered).await {
            tracing::warn!(%error, "could not edit schedule message, reposting");
            let message_id = post_schedule(http, schedule.channel_id, &rendered).await?;
            let conn = pool.get()?;
            crate::db::queries::set_message_id(&conn, schedule.id, message_id as i64)?;
        }
    } else {
        let message_id = post_schedule(http, schedule.channel_id, &rendered).await?;
        let conn = pool.get()?;
        crate::db::queries::set_message_id(&conn, schedule.id, message_id as i64)?;
    }

    Ok(())
}
