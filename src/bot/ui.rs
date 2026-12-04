use serenity::all::{
    ButtonStyle, Colour, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedAuthor,
    CreateEmbedFooter,
};

use crate::audio::QueueSnapshot;
use crate::audio::track::{TrackInfo, format_duration};

const COLOR_ACCENT: Colour = Colour::from_rgb(99, 102, 241);
const COLOR_SUCCESS: Colour = Colour::from_rgb(16, 185, 129);
const COLOR_WARN: Colour = Colour::from_rgb(245, 158, 11);
const COLOR_ERROR: Colour = Colour::from_rgb(239, 68, 68);

/// Builds the interactive player action row with Pause/Resume toggle, Skip, Loop, Queue, and Help buttons.
pub fn player_control_components(is_paused: bool, is_looping: bool) -> Vec<CreateActionRow> {
    let toggle_play_btn = if is_paused {
        CreateButton::new("music_resume")
            .label("Resume")
            .emoji('▶')
            .style(ButtonStyle::Success)
    } else {
        CreateButton::new("music_stop")
            .label("Pause")
            .emoji('⏸')
            .style(ButtonStyle::Secondary)
    };

    let skip_btn = CreateButton::new("music_skip")
        .label("Skip")
        .emoji('⏭')
        .style(ButtonStyle::Primary);

    let loop_btn = CreateButton::new("music_loop")
        .label(if is_looping { "Loop: ON" } else { "Loop" })
        .emoji('🔁')
        .style(if is_looping {
            ButtonStyle::Success
        } else {
            ButtonStyle::Secondary
        });

    let list_btn = CreateButton::new("music_list")
        .label("Queue")
        .emoji('📜')
        .style(ButtonStyle::Secondary);

    let help_btn = CreateButton::new("music_help")
        .label("Help")
        .emoji('❓')
        .style(ButtonStyle::Secondary);

    vec![CreateActionRow::Buttons(vec![
        toggle_play_btn,
        skip_btn,
        loop_btn,
        list_btn,
        help_btn,
    ])]
}

/// Builds the rich English `m/help` command reference embed.
pub fn build_help_embed(prefix: &str) -> CreateEmbed {
    let commands_guide = format!(
        "`{prefix}help` — Display this interactive command reference\n\
         `{prefix}play <name | url>` — Play a song or add it to the server queue\n\
         `{prefix}stop` — Pause the currently playing track\n\
         `{prefix}resume` — Resume playback of a paused track\n\
         `{prefix}skip` — Skip the current track and play the next song\n\
         `{prefix}loop [on | off]` — Toggle or set infinite repeat for the active track\n\
         `{prefix}list` — Show the active playback queue and track durations"
    );

    CreateEmbed::new()
        .author(CreateEmbedAuthor::new("PulseBeat • Music Control Center"))
        .title("Command Reference & Interactive Controls")
        .description(
            "Control high-fidelity voice playback using either text commands or the \
             interactive buttons attached below every player card.",
        )
        .color(COLOR_ACCENT)
        .field("Available Commands", commands_guide, false)
        .field(
            "Tips & Memory Hygiene",
            "• Supports direct URLs and instant keyword search\n\
             • Streams audio lazily with zero full-file RAM buffering\n\
             • Automatically leaves idle or empty voice channels",
            false,
        )
        .footer(CreateEmbedFooter::new(
            "All controls and live web telemetry operate in real time",
        ))
}

/// Builds the English Now Playing / Enqueued card for `m/play`.
pub fn build_play_embed(track: &TrackInfo, position: usize) -> CreateEmbed {
    let is_playing_now = position <= 1;
    let status_badge = if is_playing_now {
        "Now Playing"
    } else {
        "Added to Queue"
    };

    let title_md = if track.url.is_empty() {
        format!("**{}**", track.title)
    } else {
        format!("**[{}]({})**", track.title, track.url)
    };

    let mut embed = CreateEmbed::new()
        .author(CreateEmbedAuthor::new(format!("PulseBeat • {status_badge}")))
        .description(title_md)
        .color(if is_playing_now { COLOR_SUCCESS } else { COLOR_ACCENT })
        .field("Artist / Channel", &track.artist, true)
        .field("Duration", format_duration(track.duration_secs), true)
        .field(
            "Queue Slot",
            if is_playing_now {
                "Active (#1)".to_string()
            } else {
                format!("#{position}")
            },
            true,
        )
        .footer(CreateEmbedFooter::new(format!(
            "Requested by {} • Use the buttons below to control playback",
            track.requested_by
        )));

    if let Some(thumb) = &track.thumbnail {
        embed = embed.thumbnail(thumb);
    }

    embed
}

/// Builds a sleek status update embed for `m/stop` (pause), `m/resume`, and `m/skip`.
pub fn build_status_embed(header: &str, detail: &str, track: &TrackInfo, is_warn: bool) -> CreateEmbed {
    let mut embed = CreateEmbed::new()
        .author(CreateEmbedAuthor::new(format!("PulseBeat • {header}")))
        .title(&track.title)
        .description(detail)
        .color(if is_warn { COLOR_WARN } else { COLOR_SUCCESS })
        .field("Artist", &track.artist, true)
        .field("Duration", format_duration(track.duration_secs), true)
        .footer(CreateEmbedFooter::new(format!(
            "Originally requested by {}",
            track.requested_by
        )));

    if !track.url.is_empty() {
        embed = embed.url(&track.url);
    }
    if let Some(thumb) = &track.thumbnail {
        embed = embed.thumbnail(thumb);
    }

    embed
}

/// Builds the formatted English queue overview embed for `m/list`.
pub fn build_queue_embed(snapshot: &QueueSnapshot, prefix: &str) -> CreateEmbed {
    let Some(current) = &snapshot.now_playing else {
        return CreateEmbed::new()
            .author(CreateEmbedAuthor::new("PulseBeat • Server Queue"))
            .title("The Queue Is Currently Empty")
            .description(format!(
                "No tracks are playing right now. Start listening with `{prefix}play <song name or URL>`!"
            ))
            .color(COLOR_ACCENT);
    };

    let state_label = match (snapshot.is_paused, snapshot.is_looping) {
        (true, true) => "⏸ Paused • 🔁 Looping",
        (true, false) => "⏸ Paused",
        (false, true) => "▶ Playing • 🔁 Looping",
        (false, false) => "▶ Playing",
    };
    let progress = format!(
        "{} / {}",
        format_duration(Some(snapshot.position_secs)),
        format_duration(current.duration_secs)
    );

    let now_line = if current.url.is_empty() {
        format!(
            "**{}** — `{}`\nStatus: **{}** • Requested by `{}`",
            current.title, progress, state_label, current.requested_by
        )
    } else {
        format!(
            "**[{}]({})** — `{}`\nStatus: **{}** • Requested by `{}`",
            current.title, current.url, progress, state_label, current.requested_by
        )
    };

    let upcoming_text = if snapshot.upcoming.is_empty() {
        "_No upcoming tracks queued._".to_string()
    } else {
        let mut lines = Vec::with_capacity(snapshot.upcoming.len().min(10) + 1);
        for (idx, item) in snapshot.upcoming.iter().take(10).enumerate() {
            lines.push(format!(
                "`{:02}.` **{}** (`{}`) — *by {}*",
                idx + 2,
                truncate_label(&item.title, 48),
                format_duration(item.duration_secs),
                item.requested_by
            ));
        }
        if snapshot.upcoming.len() > 10 {
            lines.push(format!(
                "*...and **{}** more track(s) in queue*",
                snapshot.upcoming.len() - 10
            ));
        }
        lines.join("\n")
    };

    let total_tracks = 1 + snapshot.upcoming.len();
    let total_duration_secs: u64 = current.duration_secs.unwrap_or(0)
        + snapshot
            .upcoming
            .iter()
            .filter_map(|t| t.duration_secs)
            .sum::<u64>();

    let mut embed = CreateEmbed::new()
        .author(CreateEmbedAuthor::new(format!(
            "PulseBeat • Queue for {}",
            snapshot.guild_name
        )))
        .color(COLOR_ACCENT)
        .field("Now Active", now_line, false)
        .field(
            format!("Up Next ({})", snapshot.upcoming.len()),
            upcoming_text,
            false,
        )
        .footer(CreateEmbedFooter::new(format!(
            "Total tracks: {} • Est. total length: {}",
            total_tracks,
            format_duration(Some(total_duration_secs))
        )));

    if let Some(thumb) = &current.thumbnail {
        embed = embed.thumbnail(thumb);
    }

    embed
}

/// Builds a clean English notice or error embed for user feedback.
pub fn build_error_embed(message: &str) -> CreateEmbed {
    CreateEmbed::new()
        .author(CreateEmbedAuthor::new("PulseBeat • Notice"))
        .description(format!("⚠️ {message}"))
        .color(COLOR_ERROR)
}

/// Truncates long titles cleanly at a UTF-8 character boundary for compact queue listings.
fn truncate_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let clipped: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{clipped}…")
}
