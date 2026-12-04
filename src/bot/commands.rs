use std::sync::Arc;

use serenity::all::{
    ChannelId, Colour, ComponentInteraction, Context, CreateEmbed, CreateEmbedAuthor,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage, EditMessage,
    GuildId, Message, UserId,
};

use crate::audio;
use crate::bot::ui;
use crate::state::AppState;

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

    match command {
        "help" => {
            state.record_command("help");
            state.push_activity(&guild_name, "m/help", format!("Requested by {}", msg.author.name));
            send_embed(
                ctx,
                msg.channel_id,
                ui::build_help_embed(&state.config.prefix),
                None,
            )
            .await;
        }
        "play" => {
            state.record_command("play");
            handle_play(ctx, msg, state, guild_id, &guild_name, args).await;
        }
        "stop" => {
            state.record_command("stop");
            if let Err(reason) = verify_same_voice_channel(ctx, state, guild_id, msg.author.id) {
                send_embed(ctx, msg.channel_id, ui::build_error_embed(&reason), None).await;
                return;
            }
            match audio::pause_playback(state, guild_id).await {
                Ok((track, is_looping)) => {
                    state.push_activity(&guild_name, "m/stop", format!("Paused '{}'", track.title));
                    let embed = ui::build_status_embed(
                        "Playback Paused",
                        "Audio stream is paused. Use `m/resume` or click **Resume** to continue.",
                        &track,
                        true,
                    );
                    send_embed(
                        ctx,
                        msg.channel_id,
                        embed,
                        Some(ui::player_control_components(true, is_looping)),
                    )
                    .await;
                }
                Err(err) => {
                    send_embed(ctx, msg.channel_id, ui::build_error_embed(&err.to_string()), None).await;
                }
            }
        }
        "resume" => {
            state.record_command("resume");
            if let Err(reason) = verify_same_voice_channel(ctx, state, guild_id, msg.author.id) {
                send_embed(ctx, msg.channel_id, ui::build_error_embed(&reason), None).await;
                return;
            }
            match audio::resume_playback(state, guild_id).await {
                Ok((track, is_looping)) => {
                    state.push_activity(&guild_name, "m/resume", format!("Resumed '{}'", track.title));
                    let embed = ui::build_status_embed(
                        "Playback Resumed",
                        "Audio playback is active again.",
                        &track,
                        false,
                    );
                    send_embed(
                        ctx,
                        msg.channel_id,
                        embed,
                        Some(ui::player_control_components(false, is_looping)),
                    )
                    .await;
                }
                Err(err) => {
                    send_embed(ctx, msg.channel_id, ui::build_error_embed(&err.to_string()), None).await;
                }
            }
        }
        "skip" => {
            state.record_command("skip");
            if let Err(reason) = verify_same_voice_channel(ctx, state, guild_id, msg.author.id) {
                send_embed(ctx, msg.channel_id, ui::build_error_embed(&reason), None).await;
                return;
            }
            match audio::skip_track(state, guild_id).await {
                Ok(track) => {
                    state.push_activity(&guild_name, "m/skip", format!("Skipped '{}'", track.title));
                    let embed = ui::build_status_embed(
                        "Track Skipped",
                        "Moved ahead to the next song in the server queue.",
                        &track,
                        false,
                    );
                    send_embed(
                        ctx,
                        msg.channel_id,
                        embed,
                        Some(ui::player_control_components(false, false)),
                    )
                    .await;
                }
                Err(err) => {
                    send_embed(ctx, msg.channel_id, ui::build_error_embed(&err.to_string()), None).await;
                }
            }
        }
        "loop" => {
            state.record_command("loop");
            if let Err(reason) = verify_same_voice_channel(ctx, state, guild_id, msg.author.id) {
                send_embed(ctx, msg.channel_id, ui::build_error_embed(&reason), None).await;
                return;
            }
            let desired = match parse_loop_arg(args, &state.config.prefix) {
                Ok(mode) => mode,
                Err(usage_err) => {
                    send_embed(ctx, msg.channel_id, ui::build_error_embed(&usage_err), None).await;
                    return;
                }
            };
            match audio::set_or_toggle_loop(state, guild_id, desired).await {
                Ok(outcome) => {
                    let (header, detail, action_note) = if outcome.is_looping {
                        (
                            "Track Loop Enabled 🔁",
                            "The current song will repeat continuously using lazy chunk streaming.",
                            format!("Enabled loop on '{}'", outcome.track.title),
                        )
                    } else {
                        (
                            "Track Loop Disabled",
                            "Playback will advance normally to the next queued song when finished.",
                            format!("Disabled loop on '{}'", outcome.track.title),
                        )
                    };
                    state.push_activity(&guild_name, "m/loop", action_note);
                    let embed = ui::build_status_embed(
                        header,
                        detail,
                        &outcome.track,
                        !outcome.is_looping,
                    );
                    send_embed(
                        ctx,
                        msg.channel_id,
                        embed,
                        Some(ui::player_control_components(outcome.is_paused, outcome.is_looping)),
                    )
                    .await;
                }
                Err(err) => {
                    send_embed(ctx, msg.channel_id, ui::build_error_embed(&err.to_string()), None).await;
                }
            }
        }
        "list" => {
            state.record_command("list");
            let snapshot = audio::inspect_queue(state, guild_id, &guild_name).await;
            state.push_activity(
                &guild_name,
                "m/list",
                format!("Viewed queue ({} upcoming)", snapshot.upcoming.len()),
            );
            let components = snapshot
                .now_playing
                .as_ref()
                .map(|_| ui::player_control_components(snapshot.is_paused, snapshot.is_looping));
            let embed = ui::build_queue_embed(&snapshot, &state.config.prefix);
            send_embed(ctx, msg.channel_id, embed, components).await;
        }
        _ => {}
    }
}

/// Handles interactive Discord button clicks attached below player and queue cards.
pub async fn handle_button_interaction(
    ctx: &Context,
    interaction: &ComponentInteraction,
    state: &Arc<AppState>,
) {
    let Some(guild_id) = interaction.guild_id else {
        return;
    };
    let guild_name = resolve_guild_name(ctx, guild_id);
    let custom_id = interaction.data.custom_id.as_str();

    if custom_id == "music_help" {
        state.record_command("help");
        let response = CreateInteractionResponseMessage::new()
            .embed(ui::build_help_embed(&state.config.prefix))
            .ephemeral(true);
        let _ = interaction
            .create_response(&ctx.http, CreateInteractionResponse::Message(response))
            .await;
        return;
    }

    if custom_id == "music_list" {
        state.record_command("list");
        let snapshot = audio::inspect_queue(state, guild_id, &guild_name).await;
        let response = CreateInteractionResponseMessage::new()
            .embed(ui::build_queue_embed(&snapshot, &state.config.prefix))
            .ephemeral(true);
        let _ = interaction
            .create_response(&ctx.http, CreateInteractionResponse::Message(response))
            .await;
        return;
    }

    if let Err(reason) = verify_same_voice_channel(ctx, state, guild_id, interaction.user.id) {
        reply_ephemeral_error(ctx, interaction, &reason).await;
        return;
    }

    match custom_id {
        "music_stop" => {
            state.record_command("stop");
            match audio::pause_playback(state, guild_id).await {
                Ok((track, is_looping)) => {
                    state.push_activity(
                        &guild_name,
                        "Button: Pause",
                        format!("{} paused '{}'", interaction.user.name, track.title),
                    );
                    let msg = CreateInteractionResponseMessage::new()
                        .embed(ui::build_status_embed(
                            "Playback Paused",
                            &format!("Paused by **{}**.", interaction.user.name),
                            &track,
                            true,
                        ))
                        .components(ui::player_control_components(true, is_looping));
                    let _ = interaction
                        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                        .await;
                }
                Err(err) => reply_ephemeral_error(ctx, interaction, &err.to_string()).await,
            }
        }
        "music_resume" => {
            state.record_command("resume");
            match audio::resume_playback(state, guild_id).await {
                Ok((track, is_looping)) => {
                    state.push_activity(
                        &guild_name,
                        "Button: Resume",
                        format!("{} resumed '{}'", interaction.user.name, track.title),
                    );
                    let msg = CreateInteractionResponseMessage::new()
                        .embed(ui::build_status_embed(
                            "Playback Resumed",
                            &format!("Resumed by **{}**.", interaction.user.name),
                            &track,
                            false,
                        ))
                        .components(ui::player_control_components(false, is_looping));
                    let _ = interaction
                        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                        .await;
                }
                Err(err) => reply_ephemeral_error(ctx, interaction, &err.to_string()).await,
            }
        }
        "music_skip" => {
            state.record_command("skip");
            match audio::skip_track(state, guild_id).await {
                Ok(track) => {
                    state.push_activity(
                        &guild_name,
                        "Button: Skip",
                        format!("{} skipped '{}'", interaction.user.name, track.title),
                    );
                    let msg = CreateInteractionResponseMessage::new()
                        .embed(ui::build_status_embed(
                            "Track Skipped",
                            &format!("Skipped by **{}**.", interaction.user.name),
                            &track,
                            false,
                        ))
                        .components(ui::player_control_components(false, false));
                    let _ = interaction
                        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                        .await;
                }
                Err(err) => reply_ephemeral_error(ctx, interaction, &err.to_string()).await,
            }
        }
        "music_loop" => {
            state.record_command("loop");
            match audio::set_or_toggle_loop(state, guild_id, None).await {
                Ok(outcome) => {
                    let (header, detail) = if outcome.is_looping {
                        (
                            "Track Loop Enabled 🔁",
                            format!("Enabled by **{}**.", interaction.user.name),
                        )
                    } else {
                        (
                            "Track Loop Disabled",
                            format!("Disabled by **{}**.", interaction.user.name),
                        )
                    };
                    state.push_activity(
                        &guild_name,
                        "Button: Loop",
                        format!(
                            "{} set loop={} on '{}'",
                            interaction.user.name, outcome.is_looping, outcome.track.title
                        ),
                    );
                    let msg = CreateInteractionResponseMessage::new()
                        .embed(ui::build_status_embed(
                            header,
                            &detail,
                            &outcome.track,
                            !outcome.is_looping,
                        ))
                        .components(ui::player_control_components(outcome.is_paused, outcome.is_looping));
                    let _ = interaction
                        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                        .await;
                }
                Err(err) => reply_ephemeral_error(ctx, interaction, &err.to_string()).await,
            }
        }
        _ => {}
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

/// Resolves the user's voice channel, streams track metadata lazily, and updates a single status card in-place.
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

    let pending_msg = msg
        .channel_id
        .send_message(&ctx.http, CreateMessage::new().embed(loading_embed))
        .await
        .ok();

    match audio::enqueue_track(
        state,
        guild_id,
        guild_name,
        voice_channel_id,
        query,
        &msg.author.name,
    )
    .await
    {
        Ok(outcome) => {
            state.push_activity(
                guild_name,
                "m/play",
                format!("Queued '{}' (#{})", outcome.track.title, outcome.position),
            );
            let embed = ui::build_play_embed(&outcome.track, outcome.position);
            let components = ui::player_control_components(false, false);

            if let Some(mut existing) = pending_msg {
                let edit = EditMessage::new().embed(embed).components(components);
                let _ = existing.edit(&ctx.http, edit).await;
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
    components: Option<Vec<serenity::all::CreateActionRow>>,
) {
    let mut builder = CreateMessage::new().embed(embed);
    if let Some(rows) = components {
        builder = builder.components(rows);
    }
    let _ = channel_id.send_message(&ctx.http, builder).await;
}

/// Replies to a button click with a private ephemeral error embed.
async fn reply_ephemeral_error(ctx: &Context, interaction: &ComponentInteraction, message: &str) {
    let response = CreateInteractionResponseMessage::new()
        .embed(ui::build_error_embed(message))
        .ephemeral(true);
    let _ = interaction
        .create_response(&ctx.http, CreateInteractionResponse::Message(response))
        .await;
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
    let guild = ctx.cache.guild(guild_id)?;
    guild
        .voice_states
        .get(&user_id)
        .and_then(|voice_state| voice_state.channel_id)
}

/// Ensures the user invoking a playback control shares the bot's active voice channel.
fn verify_same_voice_channel(
    ctx: &Context,
    state: &Arc<AppState>,
    guild_id: GuildId,
    user_id: UserId,
) -> Result<(), String> {
    let Some(user_ch) = user_voice_channel(ctx, guild_id, user_id) else {
        return Err("You must be in a voice channel to control playback.".to_string());
    };

    if let Some(call_lock) = state.songbird.get(guild_id)
        && let Ok(call) = call_lock.try_lock()
        && let Some(bot_ch) = call.current_channel()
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
