use std::env;
use std::net::SocketAddr;

use anyhow::{Context, Result};

/// Holds validated runtime configuration loaded from environment variables.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub discord_token: Option<String>,
    pub prefix: String,
    pub web_addr: SocketAddr,
    pub max_queue_size: usize,
}

impl AppConfig {
    /// Loads and parses application configuration from `.env` and process environment.
    pub fn from_env() -> Result<Self> {
        let _ = dotenvy::dotenv();

        let discord_token = env::var("DISCORD_TOKEN")
            .ok()
            .map(|val| val.trim().to_string())
            .filter(|val| {
                !val.is_empty()
                    && val != "your_discord_bot_token_here"
                    && val != "ENTER_YOUR_BOT_TOKEN_HERE"
            });

        let prefix = env::var("BOT_PREFIX")
            .ok()
            .map(|val| val.trim().to_string())
            .filter(|val| !val.is_empty())
            .unwrap_or_else(|| "m/".to_string());

        let raw_addr = env::var("WEB_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_string());
        let web_addr: SocketAddr = raw_addr
            .parse()
            .with_context(|| format!("Invalid WEB_ADDR socket address: {raw_addr}"))?;

        let max_queue_size = env::var("MAX_QUEUE_SIZE")
            .ok()
            .and_then(|val| val.parse::<usize>().ok())
            .filter(|&size| (1..=500).contains(&size))
            .unwrap_or(100);

        Ok(Self {
            discord_token,
            prefix,
            web_addr,
            max_queue_size,
        })
    }
}
