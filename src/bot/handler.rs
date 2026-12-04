use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use serenity::all::{
    ActivityData, ChannelId, Context, EventHandler, GuildId, Interaction, Message, Ready,
    VoiceState,
};
use tracing::info;

use crate::audio;
use crate::bot::commands;
use crate::state::AppState;

/// Gateway event handler routing prefix commands, interactive buttons, and voice cleanup events.
pub struct BotHandler {
    pub state: Arc<AppState>,
}

#[async_trait]
impl EventHandler for BotHandler {
    /// Initializes bot presence, online status, and guild telemetry once connected to Discord.
    async fn ready(&self, ctx: Context, ready: Ready) {
        self.state.bot_online.store(true, Ordering::Relaxed);
        self.state
            .guild_count
            .store(ready.guilds.len(), Ordering::Relaxed);

        if let Ok(mut name) = self.state.bot_name.write() {
            *name = ready.user.name.clone();
        }

        let status_label = format!("{}help • Studio Audio", self.state.config.prefix);
        ctx.set_activity(Some(ActivityData::listening(status_label)));

        info!("Connected to Discord as {}", ready.user.name);
        self.state.push_activity(
            "Discord Gateway",
            "Connected",
            format!("Logged in as {} ({} servers)", ready.user.name, ready.guilds.len()),
        );
    }

    /// Updates cached server count once initial guild shards finish loading.
    async fn cache_ready(&self, ctx: Context, guilds: Vec<GuildId>) {
        let count = guilds.len().max(ctx.cache.guild_count());
        self.state.guild_count.store(count, Ordering::Relaxed);
    }

    /// Parses incoming messages for the configured prefix without allocating unnecessary strings.
    async fn message(&self, ctx: Context, msg: Message) {
        if msg.author.bot {
            return;
        }

        let prefix = &self.state.config.prefix;
        let Some(head) = msg.content.get(..prefix.len()) else {
            return;
        };
        if !head.eq_ignore_ascii_case(prefix) {
            return;
        }

        let body = msg.content[prefix.len()..].trim();
        if body.is_empty() {
            return;
        }

        let (raw_cmd, args) = match body.split_once(char::is_whitespace) {
            Some((cmd, rest)) => (cmd, rest.trim()),
            None => (body, ""),
        };

        let normalized = raw_cmd.to_ascii_lowercase();
        if matches!(
            normalized.as_str(),
            "help" | "play" | "stop" | "resume" | "skip" | "loop" | "list"
        ) {
            commands::dispatch_prefix_command(&ctx, &msg, &self.state, &normalized, args).await;
        }
    }

    /// Routes interactive player button clicks to the command controller.
    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        if let Interaction::Component(component) = interaction {
            commands::handle_button_interaction(&ctx, &component, &self.state).await;
        }
    }

    /// Detects bot voice kicks or empty voice channels to immediately drop idle audio resources.
    async fn voice_state_update(&self, ctx: Context, old: Option<VoiceState>, new: VoiceState) {
        let Some(guild_id) = new.guild_id.or_else(|| old.as_ref().and_then(|o| o.guild_id)) else {
            return;
        };

        let bot_id = ctx.cache.current_user().id;

        // If the bot itself was disconnected from voice, purge all guild audio resources immediately.
        if new.user_id == bot_id && new.channel_id.is_none() {
            audio::disconnect_guild(&self.state, guild_id).await;
            return;
        }

        let bot_channel_id = match self.state.songbird.get(guild_id) {
            Some(call_lock) => {
                let call = call_lock.lock().await;
                call.current_channel().map(|ch| ChannelId::new(ch.0.get()))
            }
            None => None,
        };

        let Some(active_ch) = bot_channel_id else {
            return;
        };

        let humans_remaining = {
            let Some(guild) = ctx.cache.guild(guild_id) else {
                return;
            };
            guild
                .voice_states
                .values()
                .filter(|vs| vs.channel_id == Some(active_ch) && vs.user_id != bot_id)
                .filter(|vs| {
                    vs.member
                        .as_ref()
                        .map(|m| !m.user.bot)
                        .or_else(|| guild.members.get(&vs.user_id).map(|m| !m.user.bot))
                        .unwrap_or(true)
                })
                .count()
        };

        if humans_remaining == 0 {
            let guild_name = commands::resolve_guild_name(&ctx, guild_id);
            audio::disconnect_guild(&self.state, guild_id).await;
            self.state.push_activity(
                guild_name,
                "Voice Cleanup",
                "All listeners left; disconnected voice driver and freed memory",
            );
        }
    }
}
