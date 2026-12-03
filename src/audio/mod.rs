pub mod track;

// Links enabled Symphonia codec features (AAC, MP4, MKV/WebM, MP3, Ogg/Vorbis, WAV) into Songbird's decoder registry.
use symphonia as _;

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use serde::Serialize;
use serenity::model::id::{ChannelId, GuildId};
use songbird::events::{Event, EventContext, EventHandler as VoiceEventHandler, TrackEvent};
use songbird::input::{Compose, YoutubeDl};
use songbird::tracks::PlayMode;

use crate::audio::track::TrackInfo;
use crate::state::AppState;

const IDLE_DISCONNECT_SECS: u64 = 180;

/// Outcome returned after resolving and enqueuing a requested track.
pub struct EnqueueOutcome {
    pub track: TrackInfo,
    pub position: usize,
}

/// Read-only snapshot of a guild's active playback queue for Discord embeds and web telemetry.
#[derive(Clone, Debug, Serialize)]
pub struct QueueSnapshot {
    pub guild_id: u64,
    pub guild_name: String,
    pub is_paused: bool,
    pub position_secs: u64,
    pub now_playing: Option<TrackInfo>,
    pub upcoming: Vec<TrackInfo>,
}

/// Weak-reference track lifecycle listener that purges track metadata without `Arc` cycles.
#[derive(Clone)]
struct TrackCleanupNotifier {
    state: Weak<AppState>,
    guild_id: GuildId,
    track_uuid: u128,
}

#[async_trait]
impl VoiceEventHandler for TrackCleanupNotifier {
    /// Cleans up finished track metadata and schedules an idle voice disconnect check.
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        if let Some(state) = self.state.upgrade() {
            state.remove_track_meta(self.guild_id, self.track_uuid);
            schedule_idle_disconnect(Arc::downgrade(&state), self.guild_id);
        }
        None
    }
}

/// Spawns a bounded delayed check that disconnects the voice driver if the queue stays idle.
fn schedule_idle_disconnect(weak_state: Weak<AppState>, guild_id: GuildId) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(IDLE_DISCONNECT_SECS)).await;
        let Some(state) = weak_state.upgrade() else {
            return;
        };

        let is_empty = if let Some(call_lock) = state.songbird.get(guild_id) {
            let call = call_lock.lock().await;
            call.queue().is_empty()
        } else {
            true
        };

        if is_empty && state.songbird.get(guild_id).is_some() {
            let _ = state.songbird.remove(guild_id).await;
            state.clear_guild_meta(guild_id);
            state.push_activity(
                format!("Guild {guild_id}"),
                "Auto-Leave",
                "Disconnected idle voice session to free audio buffers",
            );
        }
    });
}

/// Connects to the target voice channel (self-deafened to save memory), resolves audio lazily, and enqueues it.
pub async fn enqueue_track(
    state: &Arc<AppState>,
    guild_id: GuildId,
    guild_name: &str,
    voice_channel_id: ChannelId,
    query: &str,
    requested_by: &str,
) -> Result<EnqueueOutcome> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        bail!("Please provide a song name or URL.");
    }

    let need_join = match state.songbird.get(guild_id) {
        Some(call_lock) => {
            let call = call_lock.lock().await;
            if call.queue().len() >= state.config.max_queue_size {
                bail!(
                    "Queue limit reached ({} tracks max). Skip or wait before adding more.",
                    state.config.max_queue_size
                );
            }
            call.current_channel()
                .map(|ch| ch.0.get() != voice_channel_id.get())
                .unwrap_or(true)
        }
        None => true,
    };

    if need_join {
        let call_lock = state
            .songbird
            .join(guild_id, voice_channel_id)
            .await
            .map_err(|err| anyhow!("Failed to join voice channel: {err}"))?;
        let mut call = call_lock.lock().await;
        let _ = call.deafen(true).await;
    }

    let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    let mut source = if is_url {
        YoutubeDl::new(state.http_client.clone(), trimmed.to_string())
    } else {
        YoutubeDl::new_search(state.http_client.clone(), trimmed.to_string())
    };

    let meta = source
        .aux_metadata()
        .await
        .map_err(|err| anyhow!("Could not resolve audio track via yt-dlp: {err}"))?;

    let info = TrackInfo {
        title: meta
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| trimmed.to_string()),
        artist: meta
            .artist
            .or(meta.channel)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Unknown Artist".to_string()),
        url: meta.source_url.unwrap_or_else(|| trimmed.to_string()),
        thumbnail: meta.thumbnail,
        duration_secs: meta.duration.map(|d| d.as_secs()),
        requested_by: requested_by.to_string(),
    };

    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Voice connection closed unexpectedly."))?;

    let (track_uuid, position) = {
        let mut call = call_lock.lock().await;
        if call.queue().len() >= state.config.max_queue_size {
            bail!(
                "Queue limit reached ({} tracks max).",
                state.config.max_queue_size
            );
        }

        let handle = call.enqueue_input(source.into()).await;
        let uuid = handle.uuid().as_u128();
        let queue_pos = call.queue().len();

        let notifier = TrackCleanupNotifier {
            state: Arc::downgrade(state),
            guild_id,
            track_uuid: uuid,
        };
        let _ = handle.add_event(Event::Track(TrackEvent::End), notifier.clone());
        let _ = handle.add_event(Event::Track(TrackEvent::Error), notifier);

        (uuid, queue_pos)
    };

    state.insert_track_meta(guild_id, guild_name, track_uuid, info.clone());
    state.total_tracks_played.fetch_add(1, Ordering::Relaxed);

    Ok(EnqueueOutcome {
        track: info,
        position,
    })
}

/// Pauses the currently active track in the guild queue (`m/stop` behavior).
pub async fn pause_playback(state: &Arc<AppState>, guild_id: GuildId) -> Result<TrackInfo> {
    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Nothing is playing in this server."))?;

    let current_uuid = {
        let call = call_lock.lock().await;
        let current = call
            .queue()
            .current()
            .ok_or_else(|| anyhow!("No track is currently playing."))?;
        let _ = call.queue().pause();
        current.uuid().as_u128()
    };

    Ok(lookup_track_or_placeholder(state, guild_id, current_uuid))
}

/// Resumes a paused track in the guild queue (`m/resume` behavior).
pub async fn resume_playback(state: &Arc<AppState>, guild_id: GuildId) -> Result<TrackInfo> {
    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Nothing is queued in this server."))?;

    let current_uuid = {
        let call = call_lock.lock().await;
        let current = call
            .queue()
            .current()
            .ok_or_else(|| anyhow!("No paused track to resume."))?;
        let _ = call.queue().resume();
        current.uuid().as_u128()
    };

    Ok(lookup_track_or_placeholder(state, guild_id, current_uuid))
}

/// Skips the currently playing track and advances to the next queued item (`m/skip` behavior).
pub async fn skip_track(state: &Arc<AppState>, guild_id: GuildId) -> Result<TrackInfo> {
    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Nothing is playing in this server."))?;

    let skipped_uuid = {
        let call = call_lock.lock().await;
        let current = call
            .queue()
            .current()
            .ok_or_else(|| anyhow!("Queue is already empty."))?;
        let uuid = current.uuid().as_u128();
        let _ = call.queue().skip();
        uuid
    };

    let info = lookup_track_or_placeholder(state, guild_id, skipped_uuid);
    state.remove_track_meta(guild_id, skipped_uuid);
    Ok(info)
}

/// Builds a snapshot of a guild's current playback state and prunes any orphaned track metadata.
pub async fn inspect_queue(state: &Arc<AppState>, guild_id: GuildId, fallback_name: &str) -> QueueSnapshot {
    let guild_name = state
        .guild_meta
        .get(&guild_id)
        .map(|entry| entry.guild_name.clone())
        .unwrap_or_else(|| fallback_name.to_string());

    let Some(call_lock) = state.songbird.get(guild_id) else {
        state.clear_guild_meta(guild_id);
        return QueueSnapshot {
            guild_id: guild_id.get(),
            guild_name,
            is_paused: false,
            position_secs: 0,
            now_playing: None,
            upcoming: Vec::new(),
        };
    };

    let handles = {
        let call = call_lock.lock().await;
        call.queue().current_queue()
    };

    if handles.is_empty() {
        state.clear_guild_meta(guild_id);
        return QueueSnapshot {
            guild_id: guild_id.get(),
            guild_name,
            is_paused: false,
            position_secs: 0,
            now_playing: None,
            upcoming: Vec::new(),
        };
    }

    let (is_paused, position_secs) = match handles[0].get_info().await {
        Ok(track_state) => (
            matches!(track_state.playing, PlayMode::Pause),
            track_state.position.as_secs(),
        ),
        Err(_) => (false, 0),
    };

    let active_uuids: HashSet<u128> = handles.iter().map(|h| h.uuid().as_u128()).collect();
    if let Some(mut meta_entry) = state.guild_meta.get_mut(&guild_id) {
        meta_entry.tracks.retain(|uuid, _| active_uuids.contains(uuid));
    }

    let mut iter = handles.into_iter();
    let now_playing = iter
        .next()
        .map(|h| lookup_track_or_placeholder(state, guild_id, h.uuid().as_u128()));

    let upcoming = iter
        .map(|h| lookup_track_or_placeholder(state, guild_id, h.uuid().as_u128()))
        .collect();

    QueueSnapshot {
        guild_id: guild_id.get(),
        guild_name,
        is_paused,
        position_secs,
        now_playing,
        upcoming,
    }
}

/// Disconnects a guild's voice session and immediately frees all associated metadata and audio buffers.
pub async fn disconnect_guild(state: &Arc<AppState>, guild_id: GuildId) {
    if state.songbird.get(guild_id).is_some() {
        let _ = state.songbird.remove(guild_id).await;
    }
    state.clear_guild_meta(guild_id);
}

/// Collects queue snapshots for all guilds that currently hold active tracks.
pub async fn collect_active_queues(state: &Arc<AppState>) -> Vec<QueueSnapshot> {
    let guild_ids: Vec<(GuildId, String)> = state
        .guild_meta
        .iter()
        .map(|entry| (*entry.key(), entry.value().guild_name.clone()))
        .collect();

    let mut snapshots = Vec::with_capacity(guild_ids.len());
    for (guild_id, name) in guild_ids {
        let snap = inspect_queue(state, guild_id, &name).await;
        if snap.now_playing.is_some() {
            snapshots.push(snap);
        }
    }
    snapshots
}

/// Retrieves stored track metadata by UUID or returns a lightweight fallback descriptor.
fn lookup_track_or_placeholder(state: &Arc<AppState>, guild_id: GuildId, uuid: u128) -> TrackInfo {
    state
        .guild_meta
        .get(&guild_id)
        .and_then(|entry| entry.tracks.get(&uuid).cloned())
        .unwrap_or_else(|| TrackInfo {
            title: "Streaming Track".to_string(),
            artist: "Unknown Artist".to_string(),
            url: String::new(),
            thumbnail: None,
            duration_secs: None,
            requested_by: "User".to_string(),
        })
}
