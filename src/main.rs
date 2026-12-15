mod config;
mod data;
mod db;
mod discord;
mod domain;
mod error;

use poise::serenity_prelude as serenity;

use crate::data::Data;
use crate::error::BotError;

type Error = BotError;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,serenity=warn")),
        )
        .init();

    let config = config::Config::from_env()?;
    let token = config.token.clone();
    let guild_id = config.guild_id;
    let pool = db::init_pool(&config.database_path)?;
    match pool.get() {
        Ok(conn) => match domain::schedule::recompute_all_active(&conn) {
            Ok(count) => tracing::info!(count, "recomputed active schedule dates"),
            Err(error) => tracing::warn!(%error, "could not recompute active schedule dates"),
        },
        Err(error) => tracing::warn!(%error, "could not open database to recompute dates"),
    }
    let data = Data { pool, config };

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: vec![
                discord::commands::schedule(),
                discord::commands::item(),
                discord::commands::config(),
                discord::commands::test(),
            ],
            event_handler: |framework, event| Box::pin(event_handler(framework, event)),
            on_error: |error| Box::pin(on_error(error)),
            ..Default::default()
        })
        .setup(move |ctx, _ready, framework| {
            Box::pin(async move {
                let reminder_http = ctx.http.clone();
                let reminder_pool = data.pool.clone();
                tokio::spawn(async move {
                    discord::reminders::run(reminder_http, reminder_pool).await;
                });

                if let Some(guild_id) = guild_id {
                    poise::builtins::register_in_guild(
                        ctx,
                        &framework.options().commands,
                        serenity::GuildId::new(guild_id),
                    )
                    .await?;
                } else {
                    poise::builtins::register_globally(ctx, &framework.options().commands).await?;
                }

                match discord::sync_all_active(&ctx.http, &data.pool).await {
                    Ok(count) => tracing::info!(count, "refreshed active schedule embeds on startup"),
                    Err(error) => {
                        tracing::warn!(%error, "could not refresh active schedule embeds on startup")
                    }
                }
                Ok(data)
            })
        })
        .build();

    let intents = serenity::GatewayIntents::non_privileged();
    let mut client = serenity::ClientBuilder::new(token, intents)
        .framework(framework)
        .await?;

    tracing::info!("starting presentation reminder bot");
    client.start().await?;
    Ok(())
}

async fn event_handler(
    framework: poise::FrameworkContext<'_, Data, Error>,
    event: &serenity::FullEvent,
) -> Result<(), Error> {
    if let serenity::FullEvent::InteractionCreate { interaction } = event
        && let Some(component) = interaction.as_message_component()
    {
        discord::components::handle(framework, component).await?;
    }
    Ok(())
}

async fn on_error(error: poise::FrameworkError<'_, Data, Error>) {
    match error {
        poise::FrameworkError::Setup { error, .. } => {
            tracing::error!(%error, "framework setup failed");
        }
        poise::FrameworkError::Command { error, ctx, .. } => {
            tracing::error!(%error, "command failed");
            if let Err(send_error) = ctx
                .send(
                    poise::CreateReply::default()
                        .ephemeral(true)
                        .content(format!("Error: {error}")),
                )
                .await
            {
                tracing::warn!(%send_error, "could not send command error response");
            }
        }
        other => {
            if let Err(handler_error) = poise::builtins::on_error(other).await {
                tracing::error!(%handler_error, "framework error handler failed");
            }
        }
    }
}
