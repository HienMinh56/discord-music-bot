pub mod resolver;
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
use songbird::tracks::{LoopState, PlayMode, Track};

use crate::audio::resolver::resolve_and_prepare_input;
use crate::audio::track::TrackInfo;
use crate::state::AppState;

const IDLE_DISCONNECT_SECS: u64 = 180;

/// Outcome returned after resolving and enqueuing a requested track.
pub struct EnqueueOutcome {
    pub track: TrackInfo,
    pub position: usize,
}

/// Outcome returned after toggling or setting loop mode on the active track.
pub struct LoopOutcome {
    pub track: TrackInfo,
    pub is_looping: bool,
    pub is_paused: bool,
}

/// Read-only snapshot of a guild's active playback queue for Discord embeds and web telemetry.
#[derive(Clone, Debug, Serialize)]
pub struct QueueSnapshot {
    pub guild_id: u64,
    pub guild_name: String,
    pub is_paused: bool,
    pub is_looping: bool,
    pub position_secs: u64,
    pub now_playing: Option<TrackInfo>,
    pub upcoming: Vec<TrackInfo>,
}

impl QueueSnapshot {
    /// Creates an empty queue snapshot when no tracks are active in a guild.
    fn empty(guild_id: GuildId, guild_name: String) -> Self {
        Self {
            guild_id: guild_id.get(),
            guild_name,
            is_paused: false,
            is_looping: false,
            position_secs: 0,
            now_playing: None,
            upcoming: Vec::new(),
        }
    }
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
    /// Cleans up finished track metadata and arms a single idle-disconnect timer when the queue empties.
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        if let Some(state) = self.state.upgrade()
            && state.remove_track_meta(self.guild_id, self.track_uuid)
        {
            let weak = Arc::downgrade(&state);
            let gid = self.guild_id;
            let timer = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(IDLE_DISCONNECT_SECS)).await;
                let Some(st) = weak.upgrade() else {
                    return;
                };
                let is_idle = match st.songbird.get(gid) {
                    Some(lock) => lock.lock().await.queue().is_empty(),
                    None => true,
                };
                if is_idle {
                    disconnect_guild(&st, gid).await;
                    st.push_activity(
                        format!("Guild {gid}"),
                        "Auto-Leave",
                        "Disconnected idle voice session to free audio buffers",
                    );
                }
            });
            state.set_idle_timer(self.guild_id, timer);
        }
        None
    }
}

/// Connects to voice and resolves/pre-warms the audio stream concurrently for near-zero startup latency.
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

    let (need_join, prewarm_live_stream) = match state.songbird.get(guild_id) {
        Some(call_lock) => {
            let call = call_lock.lock().await;
            let q_len = call.queue().len();
            if q_len >= state.config.max_queue_size {
                bail!(
                    "Queue limit reached ({} tracks max). Skip or wait before adding more.",
                    state.config.max_queue_size
                );
            }
            let wrong_channel = call
                .current_channel()
                .map(|ch| ch.0.get() != voice_channel_id.get())
                .unwrap_or(true);
            (wrong_channel, q_len == 0)
        }
        None => (true, true),
    };

    let join_fut = async {
        if need_join {
            let call_lock = state
                .songbird
                .join(guild_id, voice_channel_id)
                .await
                .map_err(|err| anyhow!("Failed to join voice channel: {err}"))?;
            let _ = call_lock.lock().await.deafen(true).await;
        }
        Ok::<(), anyhow::Error>(())
    };

    let resolve_fut = resolve_and_prepare_input(
        &state.http_client,
        &state.resolve_cache,
        trimmed,
        requested_by,
        prewarm_live_stream,
    );

    let (_, (info, prepared_input)) = tokio::try_join!(join_fut, resolve_fut)?;

    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Voice connection closed unexpectedly."))?;

    let preload_time = info
        .duration_secs
        .map(Duration::from_secs)
        .filter(|&dur| dur > Duration::from_secs(6))
        .map(|dur| dur - Duration::from_secs(5));

    let (track_uuid, position) = {
        let mut call = call_lock.lock().await;
        if call.queue().len() >= state.config.max_queue_size {
            bail!(
                "Queue limit reached ({} tracks max).",
                state.config.max_queue_size
            );
        }

        let handle = call.enqueue_with_preload(Track::from(prepared_input), preload_time);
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

/// Pauses (`pause = true`) or resumes (`pause = false`) the active guild track and reports loop state.
pub async fn set_paused(state: &Arc<AppState>, guild_id: GuildId, pause: bool) -> Result<(TrackInfo, bool)> {
    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Nothing is playing in this server."))?;

    let current = {
        let call = call_lock.lock().await;
        let handle = call.queue().current().ok_or_else(|| {
            if pause {
                anyhow!("No track is currently playing.")
            } else {
                anyhow!("No paused track to resume.")
            }
        })?;
        let _ = if pause {
            call.queue().pause()
        } else {
            call.queue().resume()
        };
        handle
    };

    let is_looping = current
        .get_info()
        .await
        .map(|st| matches!(st.loops, LoopState::Infinite))
        .unwrap_or(false);

    Ok((lookup_track(state, guild_id, current.uuid().as_u128()), is_looping))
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

    let info = lookup_track(state, guild_id, skipped_uuid);
    state.remove_track_meta(guild_id, skipped_uuid);
    Ok(info)
}

/// Toggles or explicitly sets infinite lazy-stream looping on the active track (`m/loop` behavior).
pub async fn set_or_toggle_loop(
    state: &Arc<AppState>,
    guild_id: GuildId,
    desired: Option<bool>,
) -> Result<LoopOutcome> {
    let call_lock = state
        .songbird
        .get(guild_id)
        .ok_or_else(|| anyhow!("Nothing is playing in this server."))?;

    let current = call_lock
        .lock()
        .await
        .queue()
        .current()
        .ok_or_else(|| anyhow!("No track is currently playing."))?;

    let track_state = current
        .get_info()
        .await
        .map_err(|_| anyhow!("Active track already finished."))?;

    let enable = desired.unwrap_or(!matches!(track_state.loops, LoopState::Infinite));
    let res = if enable {
        current.enable_loop()
    } else {
        current.disable_loop()
    };
    res.map_err(|err| anyhow!("Could not update loop mode: {err}"))?;

    Ok(LoopOutcome {
        track: lookup_track(state, guild_id, current.uuid().as_u128()),
        is_looping: enable,
        is_paused: matches!(track_state.playing, PlayMode::Pause),
    })
}

/// Builds a snapshot of a guild's current playback state in a single metadata pass and prunes stale entries.
pub async fn inspect_queue(state: &Arc<AppState>, guild_id: GuildId, fallback_name: &str) -> QueueSnapshot {
    let guild_name = state
        .guild_meta
        .get(&guild_id)
        .map(|entry| entry.guild_name.clone())
        .unwrap_or_else(|| fallback_name.to_string());

    let Some(call_lock) = state.songbird.get(guild_id) else {
        state.clear_guild_meta(guild_id);
        return QueueSnapshot::empty(guild_id, guild_name);
    };

    let handles = call_lock.lock().await.queue().current_queue();
    if handles.is_empty() {
        return QueueSnapshot::empty(guild_id, guild_name);
    }

    let (is_paused, is_looping, position_secs) = match handles[0].get_info().await {
        Ok(st) => (
            matches!(st.playing, PlayMode::Pause),
            matches!(st.loops, LoopState::Infinite),
            st.position.as_secs(),
        ),
        Err(_) => (false, false, 0),
    };

    let uuids: Vec<u128> = handles.iter().map(|h| h.uuid().as_u128()).collect();
    let active_set: HashSet<u128> = uuids.iter().copied().collect();

    let mut resolved = Vec::with_capacity(uuids.len());
    if let Some(mut entry) = state.guild_meta.get_mut(&guild_id) {
        entry.tracks.retain(|id, _| active_set.contains(id));
        for id in &uuids {
            resolved.push(entry.tracks.get(id).cloned().unwrap_or_else(placeholder_track));
        }
    } else {
        resolved.resize_with(uuids.len(), placeholder_track);
    }

    let mut iter = resolved.into_iter();
    QueueSnapshot {
        guild_id: guild_id.get(),
        guild_name,
        is_paused,
        is_looping,
        position_secs,
        now_playing: iter.next(),
        upcoming: iter.collect(),
    }
}

/// Disconnects a guild's voice session and immediately frees all associated metadata and audio buffers.
pub async fn disconnect_guild(state: &Arc<AppState>, guild_id: GuildId) {
    if state.songbird.get(guild_id).is_some() {
        let _ = state.songbird.remove(guild_id).await;
    }
    state.clear_guild_meta(guild_id);
}

/// Disconnects all active voice sessions cleanly during application shutdown.
pub async fn disconnect_all_guilds(state: &Arc<AppState>) {
    let guild_ids: Vec<GuildId> = state.guild_meta.iter().map(|entry| *entry.key()).collect();
    for guild_id in guild_ids {
        disconnect_guild(state, guild_id).await;
    }
}

/// Collects queue snapshots for all guilds that currently hold active tracks.
pub async fn collect_active_queues(state: &Arc<AppState>) -> Vec<QueueSnapshot> {
    let guilds: Vec<(GuildId, String)> = state
        .guild_meta
        .iter()
        .map(|entry| (*entry.key(), entry.value().guild_name.clone()))
        .collect();

    let mut snapshots = Vec::with_capacity(guilds.len());
    for (guild_id, name) in guilds {
        let snap = inspect_queue(state, guild_id, &name).await;
        if snap.now_playing.is_some() {
            snapshots.push(snap);
        }
    }
    snapshots
}

/// Retrieves stored track metadata by UUID or returns a lightweight fallback descriptor.
fn lookup_track(state: &Arc<AppState>, guild_id: GuildId, uuid: u128) -> TrackInfo {
    state
        .guild_meta
        .get(&guild_id)
        .and_then(|entry| entry.tracks.get(&uuid).cloned())
        .unwrap_or_else(placeholder_track)
}

/// Creates a minimal fallback descriptor if track metadata is unavailable.
fn placeholder_track() -> TrackInfo {
    TrackInfo {
        title: "Streaming Track".to_string(),
        artist: "Unknown Artist".to_string(),
        url: String::new(),
        thumbnail: None,
        duration_secs: None,
        requested_by: "User".to_string(),
    }
}
