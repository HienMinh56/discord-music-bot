use std::sync::Arc;

use serenity::all::{
    ChannelId, Colour, ComponentInteraction, Context, CreateActionRow, CreateEmbed,
    CreateEmbedAuthor, CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage,
    EditMessage, GuildId, Message, UserId,
};

use crate::audio;
use crate::bot::ui;
use crate::state::AppState;

/// Unified response payload produced by shared command and button handlers.
struct ActionReply {
    embed: CreateEmbed,
    components: Option<Vec<CreateActionRow>>,
    ephemeral_on_button: bool,
}

/// Dispatches a prefix-matched text command (`m/help`, `m/play`, `m/stop`, `m/resume`, `m/skip`, `m/loop`, `m/list`).
pub async fn dispatch_prefix_command(
    ctx: &Context,
    msg: &Message,
    state: &Arc<AppState>,
    command: &str,
    args: &str,
) {
    let Some(guild_id) = msg.guild_id else {
        send_embed(
            ctx,
            msg.channel_id,
            ui::build_error_embed("Music commands can only be used inside a Discord server."),
            None,
        )
        .await;
        return;
    };

    let guild_name = resolve_guild_name(ctx, guild_id);
    if command == "play" {
        state.record_command("play");
        handle_play(ctx, msg, state, guild_id, &guild_name, args).await;
        return;
    }

    match execute_control_action(
        ctx,
        state,
        guild_id,
        &guild_name,
        msg.author.id,
        &msg.author.name,
        command,
        args,
        false,
    )
    .await
    {
        Ok(reply) => send_embed(ctx, msg.channel_id, reply.embed, reply.components).await,
        Err(reason) => send_embed(ctx, msg.channel_id, ui::build_error_embed(&reason), None).await,
    }
}

/// Handles interactive Discord button clicks using the same unified control logic as text commands.
pub async fn handle_button_interaction(
    ctx: &Context,
    interaction: &ComponentInteraction,
    state: &Arc<AppState>,
) {
    let Some(guild_id) = interaction.guild_id else {
        return;
    };
    let Some(command) = interaction.data.custom_id.strip_prefix("music_") else {
        return;
    };

    let guild_name = resolve_guild_name(ctx, guild_id);
    let msg = match execute_control_action(
        ctx,
        state,
        guild_id,
        &guild_name,
        interaction.user.id,
        &interaction.user.name,
        command,
        "",
        true,
    )
    .await
    {
        Ok(reply) => {
            let mut builder = CreateInteractionResponseMessage::new()
                .embed(reply.embed)
                .ephemeral(reply.ephemeral_on_button);
            if let Some(rows) = reply.components {
                builder = builder.components(rows);
            }
            builder
        }
        Err(reason) => CreateInteractionResponseMessage::new()
            .embed(ui::build_error_embed(&reason))
            .ephemeral(true),
    };

    let _ = interaction
        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
        .await;
}

/// Executes `help`, `list`, `stop`, `resume`, `skip`, or `loop` for both prefix and button triggers.
#[allow(clippy::too_many_arguments)]
async fn execute_control_action(
    ctx: &Context,
    state: &Arc<AppState>,
    guild_id: GuildId,
    guild_name: &str,
    user_id: UserId,
    user_name: &str,
    command: &str,
    args: &str,
    from_button: bool,
) -> Result<ActionReply, String> {
    match command {
        "help" => {
            state.record_command("help");
            if !from_button {
                state.push_activity(guild_name, "m/help", format!("Requested by {user_name}"));
            }
            return Ok(ActionReply {
                embed: ui::build_help_embed(&state.config.prefix),
                components: None,
                ephemeral_on_button: true,
            });
        }
        "list" => {
            state.record_command("list");
            let snapshot = audio::inspect_queue(state, guild_id, guild_name).await;
            if !from_button {
                state.push_activity(
                    guild_name,
                    "m/list",
                    format!("Viewed queue ({} upcoming)", snapshot.upcoming.len()),
                );
            }
            let components = (!from_button)
                .then_some(())
                .and(snapshot.now_playing.as_ref())
                .map(|_| ui::player_control_components(snapshot.is_paused, snapshot.is_looping));
            return Ok(ActionReply {
                embed: ui::build_queue_embed(&snapshot, &state.config.prefix),
                components,
                ephemeral_on_button: true,
            });
        }
        _ => {}
    }

    verify_same_voice_channel(ctx, state, guild_id, user_id).await?;
    let src_tag = if from_button { "Button" } else { "Command" };

    match command {
        "stop" => {
            state.record_command("stop");
            let (track, is_looping) = audio::set_paused(state, guild_id, true)
                .await
                .map_err(|e| e.to_string())?;
            state.push_activity(guild_name, format!("{src_tag}: Pause"), format!("{user_name} paused '{}'", track.title));
            Ok(ActionReply {
                embed: ui::build_status_embed(
                    "Playback Paused",
                    &format!("Paused by **{user_name}**. Use `m/resume` or click **Resume** to continue."),
                    &track,
                    true,
                ),
                components: Some(ui::player_control_components(true, is_looping)),
                ephemeral_on_button: false,
            })
        }
        "resume" => {
            state.record_command("resume");
            let (track, is_looping) = audio::set_paused(state, guild_id, false)
                .await
                .map_err(|e| e.to_string())?;
            state.push_activity(guild_name, format!("{src_tag}: Resume"), format!("{user_name} resumed '{}'", track.title));
            Ok(ActionReply {
                embed: ui::build_status_embed(
                    "Playback Resumed",
                    &format!("Resumed by **{user_name}**."),
                    &track,
                    false,
                ),
                components: Some(ui::player_control_components(false, is_looping)),
                ephemeral_on_button: false,
            })
        }
        "skip" => {
            state.record_command("skip");
            let track = audio::skip_track(state, guild_id)
                .await
                .map_err(|e| e.to_string())?;
            state.push_activity(guild_name, format!("{src_tag}: Skip"), format!("{user_name} skipped '{}'", track.title));
            Ok(ActionReply {
                embed: ui::build_status_embed(
                    "Track Skipped",
                    &format!("Skipped by **{user_name}**. Advancing to the next queued song."),
                    &track,
                    false,
                ),
                components: Some(ui::player_control_components(false, false)),
                ephemeral_on_button: false,
            })
        }
        "loop" => {
            state.record_command("loop");
            let desired = parse_loop_arg(args, &state.config.prefix)?;
            let outcome = audio::set_or_toggle_loop(state, guild_id, desired)
                .await
                .map_err(|e| e.to_string())?;
            let (header, detail) = if outcome.is_looping {
                (
                    "Track Loop Enabled 🔁",
                    format!("Enabled by **{user_name}**. Current song will repeat continuously."),
                )
            } else {
                (
                    "Track Loop Disabled",
                    format!("Disabled by **{user_name}**. Queue will advance normally."),
                )
            };
            state.push_activity(
                guild_name,
                format!("{src_tag}: Loop"),
                format!("{user_name} set loop={} on '{}'", outcome.is_looping, outcome.track.title),
            );
            Ok(ActionReply {
                embed: ui::build_status_embed(header, &detail, &outcome.track, !outcome.is_looping),
                components: Some(ui::player_control_components(outcome.is_paused, outcome.is_looping)),
                ephemeral_on_button: false,
            })
        }
        _ => Err("Unsupported music action.".to_string()),
    }
}

/// Parses optional `on` / `off` arguments for the `m/loop` command.
pub fn parse_loop_arg(args: &str, prefix: &str) -> Result<Option<bool>, String> {
    match args.trim().to_ascii_lowercase().as_str() {
        "" | "toggle" => Ok(None),
        "on" | "enable" | "true" | "1" => Ok(Some(true)),
        "off" | "disable" | "false" | "0" => Ok(Some(false)),
        _ => Err(format!(
            "Invalid loop option. Use `{prefix}loop`, `{prefix}loop on`, or `{prefix}loop off`."
        )),
    }
}

/// Resolves the user's voice channel, prepares the audio stream concurrently, and updates the status card in-place.
async fn handle_play(
    ctx: &Context,
    msg: &Message,
    state: &Arc<AppState>,
    guild_id: GuildId,
    guild_name: &str,
    query: &str,
) {
    if query.trim().is_empty() {
        let usage = format!(
            "Please specify a song name or URL.\nExample: `{}play Daft Punk Veridis Quo`",
            state.config.prefix
        );
        send_embed(ctx, msg.channel_id, ui::build_error_embed(&usage), None).await;
        return;
    }

    let Some(voice_channel_id) = user_voice_channel(ctx, guild_id, msg.author.id) else {
        send_embed(
            ctx,
            msg.channel_id,
            ui::build_error_embed("Join a voice channel first before starting playback."),
            None,
        )
        .await;
        return;
    };

    let loading_embed = CreateEmbed::new()
        .author(CreateEmbedAuthor::new("PulseBeat • Audio Resolver"))
        .description(format!("🔎 Searching and preparing **`{}`**...", query.trim()))
        .color(Colour::from_rgb(99, 102, 241));

    let send_loading_fut = async {
        msg.channel_id
            .send_message(&ctx.http, CreateMessage::new().embed(loading_embed))
            .await
            .ok()
    };
    let enqueue_fut = audio::enqueue_track(
        state,
        guild_id,
        guild_name,
        voice_channel_id,
        query,
        &msg.author.name,
    );

    let (pending_msg, enqueue_res) = tokio::join!(send_loading_fut, enqueue_fut);

    match enqueue_res {
        Ok(outcome) => {
            state.push_activity(
                guild_name,
                "m/play",
                format!("Queued '{}' (#{})", outcome.track.title, outcome.position),
            );
            let embed = ui::build_play_embed(&outcome.track, outcome.position);
            let components = ui::player_control_components(false, false);

            if let Some(mut existing) = pending_msg {
                let _ = existing
                    .edit(&ctx.http, EditMessage::new().embed(embed).components(components))
                    .await;
            } else {
                send_embed(ctx, msg.channel_id, embed, Some(components)).await;
            }
        }
        Err(err) => {
            let err_embed = ui::build_error_embed(&err.to_string());
            if let Some(mut existing) = pending_msg {
                let _ = existing.edit(&ctx.http, EditMessage::new().embed(err_embed)).await;
            } else {
                send_embed(ctx, msg.channel_id, err_embed, None).await;
            }
        }
    }
}

/// Sends an embed message with optional interactive components to a text channel.
async fn send_embed(
    ctx: &Context,
    channel_id: ChannelId,
    embed: CreateEmbed,
    components: Option<Vec<CreateActionRow>>,
) {
    let mut builder = CreateMessage::new().embed(embed);
    if let Some(rows) = components {
        builder = builder.components(rows);
    }
    let _ = channel_id.send_message(&ctx.http, builder).await;
}

/// Looks up the human-readable guild name from Serenity's gateway cache.
pub fn resolve_guild_name(ctx: &Context, guild_id: GuildId) -> String {
    ctx.cache
        .guild(guild_id)
        .map(|guild| guild.name.clone())
        .unwrap_or_else(|| format!("Server {guild_id}"))
}

/// Finds which voice channel a specific user is currently connected to within a guild.
fn user_voice_channel(ctx: &Context, guild_id: GuildId, user_id: UserId) -> Option<ChannelId> {
    ctx.cache
        .guild(guild_id)?
        .voice_states
        .get(&user_id)
        .and_then(|vs| vs.channel_id)
}

/// Deterministically verifies that the invoking user is inside the bot's active voice channel.
async fn verify_same_voice_channel(
    ctx: &Context,
    state: &Arc<AppState>,
    guild_id: GuildId,
    user_id: UserId,
) -> Result<(), String> {
    let Some(user_ch) = user_voice_channel(ctx, guild_id, user_id) else {
        return Err("You must be in a voice channel to control playback.".to_string());
    };

    if let Some(call_lock) = state.songbird.get(guild_id)
        && let Some(bot_ch) = call_lock.lock().await.current_channel()
        && bot_ch.0.get() != user_ch.get()
    {
        return Err("Please join the same voice channel as the bot to control playback.".to_string());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_loop_arg;

    /// Verifies toggle, explicit enable/disable, and invalid argument handling for `m/loop`.
    #[test]
    fn parses_loop_arguments_accurately() {
        assert_eq!(parse_loop_arg("", "m/"), Ok(None));
        assert_eq!(parse_loop_arg("toggle", "m/"), Ok(None));
        assert_eq!(parse_loop_arg("on", "m/"), Ok(Some(true)));
        assert_eq!(parse_loop_arg("OFF", "m/"), Ok(Some(false)));
        assert!(parse_loop_arg("forever", "m/").is_err());
    }
}
