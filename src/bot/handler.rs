use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use serenity::all::{
    ActivityData, ChannelId, Context, EventHandler, Guild, GuildId, Interaction, Message, Ready,
    UnavailableGuild, VoiceState,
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
        self.state
            .guild_count
            .store(guilds.len().max(ctx.cache.guild_count()), Ordering::Relaxed);
    }

    /// Keeps guild telemetry count accurate when the bot joins a new server.
    async fn guild_create(&self, ctx: Context, _guild: Guild, _is_new: Option<bool>) {
        self.state
            .guild_count
            .store(ctx.cache.guild_count(), Ordering::Relaxed);
    }

    /// Purges voice resources and updates guild count if the bot leaves or is removed from a server.
    async fn guild_delete(&self, ctx: Context, incomplete: UnavailableGuild, _full: Option<Guild>) {
        if !incomplete.unavailable {
            audio::disconnect_guild(&self.state, incomplete.id).await;
        }
        self.state
            .guild_count
            .store(ctx.cache.guild_count(), Ordering::Relaxed);
    }

    /// Parses incoming messages for the configured prefix without unnecessary heap allocations.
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

        let (raw_cmd, args) = body
            .split_once(char::is_whitespace)
            .map_or((body, ""), |(cmd, rest)| (cmd, rest.trim()));

        let normalized = raw_cmd.to_ascii_lowercase();
        if matches!(
            normalized.as_str(),
            "help" | "play" | "stop" | "resume" | "skip" | "loop" | "list"
        ) {
            commands::dispatch_prefix_command(&ctx, &msg, &self.state, &normalized, args).await;
        }
    }

    /// Routes interactive player button clicks to the unified command controller.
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
        if new.user_id == bot_id && new.channel_id.is_none() {
            audio::disconnect_guild(&self.state, guild_id).await;
            return;
        }

        let Some(call_lock) = self.state.songbird.get(guild_id) else {
            return;
        };
        let Some(active_ch) = call_lock
            .lock()
            .await
            .current_channel()
            .map(|ch| ChannelId::new(ch.0.get()))
        else {
            return;
        };

        let has_human_listener = {
            let Some(guild) = ctx.cache.guild(guild_id) else {
                return;
            };
            guild
                .voice_states
                .values()
                .filter(|vs| vs.channel_id == Some(active_ch) && vs.user_id != bot_id)
                .any(|vs| {
                    vs.member
                        .as_ref()
                        .map(|m| !m.user.bot)
                        .or_else(|| guild.members.get(&vs.user_id).map(|m| !m.user.bot))
                        .unwrap_or(true)
                })
        };

        if !has_human_listener {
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
