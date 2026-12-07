pub mod commands;
pub mod handler;
pub mod ui;

use std::sync::Arc;

use anyhow::{Context, Result};
use serenity::Client;
use serenity::all::GatewayIntents;
use serenity::cache::Settings as CacheSettings;
use songbird::serenity::SerenityInit;

use crate::bot::handler::BotHandler;
use crate::state::AppState;

/// Builds a memory-tuned Serenity client retaining only guild voice states in cache.
pub async fn build_discord_client(token: &str, state: Arc<AppState>) -> Result<Client> {
    let intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_VOICE_STATES
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT;

    // Retain only guild structures (for voice_states & guild name); disable messages, channels, and users maps.
    let mut cache_settings = CacheSettings::default();
    cache_settings.max_messages = 0;
    cache_settings.cache_channels = false;
    cache_settings.cache_users = false;

    let songbird = Arc::clone(&state.songbird);
    Client::builder(token, intents)
        .cache_settings(cache_settings)
        .event_handler(BotHandler { state })
        .register_songbird_with(songbird)
        .await
        .context("Failed to initialize Discord client")
}
