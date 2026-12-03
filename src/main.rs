mod audio;
mod bot;
mod config;
mod state;
mod web;

use std::sync::Arc;

use anyhow::Result;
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
    let songbird = Songbird::serenity();
    let state = AppState::new(config.clone(), songbird)?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let web_state = Arc::clone(&state);
    let web_handle = tokio::spawn(async move {
        if let Err(err) = web::run_web_server(config.web_addr, web_state, shutdown_rx).await {
            error!("Web dashboard server error: {err:#}");
        }
    });

    if let Some(token) = config.discord_token.clone() {
        let mut discord_client = bot::build_discord_client(&token, Arc::clone(&state)).await?;
        let shard_manager = Arc::clone(&discord_client.shard_manager);

        let bot_handle = tokio::spawn(async move {
            if let Err(err) = discord_client.start().await {
                error!("Discord gateway client stopped: {err:#}");
            }
        });

        wait_for_shutdown_signal().await;
        info!("Shutting down Discord shards, voice sessions, and web server...");

        let _ = shutdown_tx.send(true);
        shard_manager.shutdown_all().await;
        cleanup_all_voice_sessions(&state).await;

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

        wait_for_shutdown_signal().await;
        info!("Shutting down web server...");
        let _ = shutdown_tx.send(true);
        let _ = web_handle.await;
    }

    Ok(())
}

/// Configures structured console logging with sensible defaults (`info` level).
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("musicbot=info,tower_http=warn,serenity=warn,songbird=warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}

/// Awaits OS termination (`Ctrl+C`) to trigger deterministic resource cleanup.
async fn wait_for_shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Disconnects any active voice drivers and clears guild metadata maps prior to process exit.
async fn cleanup_all_voice_sessions(state: &Arc<AppState>) {
    let active_guilds: Vec<_> = state.guild_meta.iter().map(|entry| *entry.key()).collect();
    for guild_id in active_guilds {
        audio::disconnect_guild(state, guild_id).await;
    }
}
