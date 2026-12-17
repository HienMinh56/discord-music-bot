#![deny(unused)]

mod audio;
mod bot;
mod config;
mod state;
mod web;

use std::sync::Arc;

use anyhow::Result;
use serenity::gateway::GatewayError;
use serenity::prelude::SerenityError;
use songbird::Songbird;
use tokio::sync::watch;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::AppConfig;
use crate::state::AppState;

/// Application entry point coordinating logging, shared state, web analytics, and Discord gateway lifecycle.
#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();

    let config = AppConfig::from_env()?;
    let state = AppState::new(config.clone(), Songbird::serenity())?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let web_state = Arc::clone(&state);
    let web_handle = tokio::spawn(async move {
        if let Err(err) = web::run_web_server(config.web_addr, web_state, shutdown_rx).await {
            error!("Web dashboard server error: {err:#}");
        }
    });

    if let Some(token) = config.discord_token.as_deref() {
        let mut discord_client = bot::build_discord_client(token, Arc::clone(&state)).await?;
        let shard_manager = Arc::clone(&discord_client.shard_manager);
        let err_state = Arc::clone(&state);

        let bot_handle = tokio::spawn(async move {
            if let Err(err) = discord_client.start().await {
                let hint = diagnose_discord_error(&err);
                error!("Discord gateway client stopped: {err:#} — {hint}");
                err_state.push_activity(
                    "Discord Gateway",
                    "Connection Error",
                    format!("{err} — {hint}"),
                );
            }
        });

        let _ = tokio::signal::ctrl_c().await;
        info!("Shutting down Discord shards, voice sessions, and web server...");

        let _ = shutdown_tx.send(true);
        shard_manager.shutdown_all().await;
        audio::disconnect_all_guilds(&state).await;

        let _ = tokio::join!(bot_handle, web_handle);
    } else {
        warn!(
            "DISCORD_TOKEN is not set in .env — running in Web Analytics Preview Mode at http://{}",
            config.web_addr
        );
        state.push_activity(
            "Configuration",
            "Preview Mode",
            "Set DISCORD_TOKEN in .env to connect the bot to Discord",
        );

        let _ = tokio::signal::ctrl_c().await;
        info!("Shutting down web server...");
        let _ = shutdown_tx.send(true);
        let _ = web_handle.await;
    }

    Ok(())
}

/// Maps common Discord gateway failures to actionable configuration guidance.
fn diagnose_discord_error(err: &SerenityError) -> &'static str {
    match err {
        SerenityError::Gateway(GatewayError::DisallowedGatewayIntents) => {
            "Enable 'MESSAGE CONTENT INTENT' in Discord Developer Portal -> Bot -> Privileged Gateway Intents"
        }
        SerenityError::Gateway(GatewayError::InvalidAuthentication) => {
            "Verify DISCORD_TOKEN in .env (reset token in Discord Developer Portal -> Bot if needed)"
        }
        _ => "Check internet connectivity, bot token validity, and Privileged Gateway Intents",
    }
}

/// Configures structured console logging with sensible defaults (`info` level).
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("musicbot=info,tower_http=warn,serenity=warn,songbird=warn")
    });
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}
