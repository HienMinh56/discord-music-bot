use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use dashmap::DashMap;
use reqwest::Client;
use serde::Serialize;
use serenity::model::id::GuildId;
use songbird::Songbird;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::task::JoinHandle;

use crate::audio::resolver::ResolveCache;
use crate::audio::track::TrackInfo;
use crate::config::AppConfig;

const MAX_ACTIVITY_LOGS: usize = 40;

/// Fixed-size atomic counters for each supported bot command (zero heap allocation).
#[derive(Default)]
pub struct CommandMetrics {
    pub help: AtomicU64,
    pub play: AtomicU64,
    pub stop: AtomicU64,
    pub resume: AtomicU64,
    pub skip: AtomicU64,
    pub loop_cmd: AtomicU64,
    pub list: AtomicU64,
}

/// Serializable snapshot of command invocation counts for the web dashboard.
#[derive(Clone, Debug, Serialize)]
pub struct CommandMetricsSnapshot {
    pub help: u64,
    pub play: u64,
    pub stop: u64,
    pub resume: u64,
    pub skip: u64,
    #[serde(rename = "loop")]
    pub loop_cmd: u64,
    pub list: u64,
}

impl CommandMetricsSnapshot {
    /// Computes the total number of executed commands without maintaining a duplicate counter.
    pub fn total(&self) -> u64 {
        self.help + self.play + self.stop + self.resume + self.skip + self.loop_cmd + self.list
    }
}

/// Single bounded activity event displayed on the live web dashboard.
#[derive(Clone, Debug, Serialize)]
pub struct ActivityEntry {
    pub timestamp_secs: u64,
    pub guild: String,
    pub action: String,
    pub detail: String,
}

/// Per-guild metadata and single-instance idle disconnect timer handle.
pub struct GuildAudioMeta {
    pub guild_name: String,
    pub tracks: HashMap<u128, TrackInfo>,
    pub idle_task: Option<JoinHandle<()>>,
}

impl Drop for GuildAudioMeta {
    /// Cancels any pending idle-disconnect timer automatically when guild metadata is evicted.
    fn drop(&mut self) {
        if let Some(handle) = self.idle_task.take() {
            handle.abort();
        }
    }
}

/// Throttled process resource reader that inspects only the current PID to avoid OS scan overhead.
struct ProcessMonitor {
    system: System,
    pid: Option<Pid>,
    last_refresh: Instant,
    cached_memory_bytes: u64,
    cached_cpu_percent: f32,
}

impl ProcessMonitor {
    /// Initializes a lightweight process monitor bound strictly to the current process ID.
    fn new() -> Self {
        Self {
            system: System::new(),
            pid: sysinfo::get_current_pid().ok(),
            last_refresh: Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
            cached_memory_bytes: 0,
            cached_cpu_percent: 0.0,
        }
    }

    /// Refreshes memory and CPU metrics for the current process at most once every 2 seconds.
    fn sample(&mut self) -> (u64, f32) {
        if self.last_refresh.elapsed() >= Duration::from_secs(2) {
            if let Some(pid) = self.pid {
                let kind = ProcessRefreshKind::nothing().with_memory().with_cpu();
                self.system
                    .refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, kind);
                if let Some(proc_info) = self.system.process(pid) {
                    self.cached_memory_bytes = proc_info.memory();
                    self.cached_cpu_percent = proc_info.cpu_usage();
                }
            }
            self.last_refresh = Instant::now();
        }
        (self.cached_memory_bytes, self.cached_cpu_percent)
    }
}

/// Shared, thread-safe, memory-bounded application state used by Discord and Web modules.
pub struct AppState {
    pub config: AppConfig,
    pub started_at: Instant,
    pub bot_online: AtomicBool,
    pub bot_name: RwLock<String>,
    pub guild_count: AtomicUsize,
    pub total_tracks_played: AtomicU64,
    pub command_metrics: CommandMetrics,
    pub http_client: Client,
    pub resolve_cache: ResolveCache,
    pub songbird: Arc<Songbird>,
    pub guild_meta: DashMap<GuildId, GuildAudioMeta>,
    activity_log: Mutex<VecDeque<ActivityEntry>>,
    process_monitor: Mutex<ProcessMonitor>,
}

impl AppState {
    /// Constructs a new `AppState` with connection-pooled HTTP client and pre-sized ring buffers.
    pub fn new(config: AppConfig, songbird: Arc<Songbird>) -> Result<Arc<Self>> {
        let http_client = Client::builder()
            .pool_max_idle_per_host(6)
            .pool_idle_timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(8))
            .tcp_nodelay(true)
            .user_agent("PulseBeat-DiscordMusicBot/1.0")
            .build()?;

        let state = Arc::new(Self {
            config,
            started_at: Instant::now(),
            bot_online: AtomicBool::new(false),
            bot_name: RwLock::new("Offline (Web Preview Mode)".to_string()),
            guild_count: AtomicUsize::new(0),
            total_tracks_played: AtomicU64::new(0),
            command_metrics: CommandMetrics::default(),
            http_client,
            resolve_cache: ResolveCache::new(),
            songbird,
            guild_meta: DashMap::new(),
            activity_log: Mutex::new(VecDeque::with_capacity(MAX_ACTIVITY_LOGS)),
            process_monitor: Mutex::new(ProcessMonitor::new()),
        });

        state.push_activity("System", "Startup", "Analytics engine and audio manager initialized");
        Ok(state)
    }

    /// Increments the specific command counter atomically.
    pub fn record_command(&self, command: &str) {
        let counter = match command {
            "help" => &self.command_metrics.help,
            "play" => &self.command_metrics.play,
            "stop" => &self.command_metrics.stop,
            "resume" => &self.command_metrics.resume,
            "skip" => &self.command_metrics.skip,
            "loop" => &self.command_metrics.loop_cmd,
            "list" => &self.command_metrics.list,
            _ => return,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns a point-in-time snapshot of all command execution counts.
    pub fn snapshot_command_metrics(&self) -> CommandMetricsSnapshot {
        CommandMetricsSnapshot {
            help: self.command_metrics.help.load(Ordering::Relaxed),
            play: self.command_metrics.play.load(Ordering::Relaxed),
            stop: self.command_metrics.stop.load(Ordering::Relaxed),
            resume: self.command_metrics.resume.load(Ordering::Relaxed),
            skip: self.command_metrics.skip.load(Ordering::Relaxed),
            loop_cmd: self.command_metrics.loop_cmd.load(Ordering::Relaxed),
            list: self.command_metrics.list.load(Ordering::Relaxed),
        }
    }

    /// Appends an event to the fixed-capacity activity ring buffer, evicting the oldest entry if full.
    pub fn push_activity(&self, guild: impl Into<String>, action: impl Into<String>, detail: impl Into<String>) {
        let timestamp_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_secs())
            .unwrap_or(0);

        if let Ok(mut log) = self.activity_log.lock() {
            if log.len() >= MAX_ACTIVITY_LOGS {
                log.pop_front();
            }
            log.push_back(ActivityEntry {
                timestamp_secs,
                guild: guild.into(),
                action: action.into(),
                detail: detail.into(),
            });
        }
    }

    /// Returns recent activity entries ordered from newest to oldest.
    pub fn recent_activities(&self) -> Vec<ActivityEntry> {
        self.activity_log
            .lock()
            .map(|log| log.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// Stores metadata for an enqueued track and cancels any pending idle-disconnect timer.
    pub fn insert_track_meta(&self, guild_id: GuildId, guild_name: &str, track_uuid: u128, info: TrackInfo) {
        let mut entry = self
            .guild_meta
            .entry(guild_id)
            .or_insert_with(|| GuildAudioMeta {
                guild_name: guild_name.to_string(),
                tracks: HashMap::new(),
                idle_task: None,
            });
        if let Some(prev_timer) = entry.idle_task.take() {
            prev_timer.abort();
        }
        entry.guild_name.clear();
        entry.guild_name.push_str(guild_name);
        entry.tracks.insert(track_uuid, info);
    }

    /// Removes finished track metadata and returns `true` if no active tracks remain in the guild.
    pub fn remove_track_meta(&self, guild_id: GuildId, track_uuid: u128) -> bool {
        let mut empty = false;
        if let Some(mut entry) = self.guild_meta.get_mut(&guild_id) {
            entry.tracks.remove(&track_uuid);
            if entry.tracks.capacity() > 32 && entry.tracks.len() < 8 {
                entry.tracks.shrink_to(8);
            }
            empty = entry.tracks.is_empty();
        }
        empty
    }

    /// Replaces any existing idle timer for the guild so at most one timer task exists per guild.
    pub fn set_idle_timer(&self, guild_id: GuildId, task: JoinHandle<()>) {
        if let Some(mut entry) = self.guild_meta.get_mut(&guild_id) {
            if let Some(prev) = entry.idle_task.replace(task) {
                prev.abort();
            }
        } else {
            task.abort();
        }
    }

    /// Completely purges all stored track metadata and aborts timers for a guild upon disconnect.
    pub fn clear_guild_meta(&self, guild_id: GuildId) {
        self.guild_meta.remove(&guild_id);
    }

    /// Samples current process resident memory (bytes) and CPU usage percentage.
    pub fn process_resources(&self) -> (u64, f32) {
        self.process_monitor
            .lock()
            .map(|mut monitor| monitor.sample())
            .unwrap_or((0, 0.0))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use serenity::model::id::GuildId;
    use songbird::Songbird;

    use super::{AppState, MAX_ACTIVITY_LOGS};
    use crate::audio::track::TrackInfo;
    use crate::config::AppConfig;

    /// Builds an isolated `AppState` instance for deterministic unit testing.
    fn sample_state() -> std::sync::Arc<AppState> {
        let cfg = AppConfig {
            discord_token: None,
            prefix: "m/".to_string(),
            web_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3000),
            max_queue_size: 50,
        };
        AppState::new(cfg, Songbird::serenity()).expect("state initialization must succeed")
    }

    /// Ensures the activity ring buffer never exceeds `MAX_ACTIVITY_LOGS` entries.
    #[test]
    fn caps_activity_ring_buffer_size() {
        let state = sample_state();
        for idx in 0..75 {
            state.push_activity("Guild", "m/play", format!("Track #{idx}"));
        }
        let items = state.recent_activities();
        assert_eq!(items.len(), MAX_ACTIVITY_LOGS);
        assert_eq!(items[0].detail, "Track #74");
    }

    /// Ensures removing the last track reports empty status and `clear_guild_meta` frees the guild entry.
    #[test]
    fn tracks_removal_and_evicts_guild_metadata() {
        let state = sample_state();
        let guild_id = GuildId::new(1001);
        let track = TrackInfo {
            title: "Test Song".to_string(),
            artist: "Artist".to_string(),
            url: "https://example.com".to_string(),
            thumbnail: None,
            duration_secs: Some(180),
            requested_by: "Tester".to_string(),
        };

        state.insert_track_meta(guild_id, "Test Server", 42, track);
        assert_eq!(state.guild_meta.len(), 1);
        assert!(state.remove_track_meta(guild_id, 42));

        state.clear_guild_meta(guild_id);
        assert_eq!(state.guild_meta.len(), 0);
    }

    /// Verifies atomic command counters and computed total update accurately.
    #[test]
    fn records_command_metrics_accurately() {
        let state = sample_state();
        state.record_command("play");
        state.record_command("play");
        state.record_command("skip");
        state.record_command("loop");

        let snap = state.snapshot_command_metrics();
        assert_eq!(snap.play, 2);
        assert_eq!(snap.skip, 1);
        assert_eq!(snap.loop_cmd, 1);
        assert_eq!(snap.stop, 0);
        assert_eq!(snap.total(), 4);
    }
}
