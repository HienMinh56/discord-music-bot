use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::audio::{self, QueueSnapshot};
use crate::state::{ActivityEntry, AppState, CommandMetricsSnapshot};

/// Complete real-time telemetry payload served to the English web analytics dashboard.
#[derive(Serialize)]
pub struct DashboardStats {
    pub bot_name: String,
    pub bot_online: bool,
    pub prefix: String,
    pub max_queue_size: usize,
    pub uptime_secs: u64,
    pub guild_count: usize,
    pub active_voice_sessions: usize,
    pub total_commands: u64,
    pub total_tracks_played: u64,
    pub memory_mb: f64,
    pub cpu_percent: f32,
    pub command_metrics: CommandMetricsSnapshot,
    pub active_queues: Vec<QueueSnapshot>,
    pub recent_activities: Vec<ActivityEntry>,
}

/// Lightweight health status payload for uptime monitors.
#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub uptime_secs: u64,
}

/// Handles `GET /api/stats` by assembling current process metrics, queue states, and command counters.
pub async fn get_stats(State(state): State<Arc<AppState>>) -> Json<DashboardStats> {
    let bot_name = state
        .bot_name
        .read()
        .map(|n| n.clone())
        .unwrap_or_else(|_| "PulseBeat".to_string());

    let (mem_bytes, cpu_percent) = state.process_resources();
    let memory_mb = (mem_bytes as f64) / (1024.0 * 1024.0);

    let active_queues = audio::collect_active_queues(&state).await;
    let active_voice_sessions = active_queues.len();

    Json(DashboardStats {
        bot_name,
        bot_online: state.bot_online.load(Ordering::Relaxed),
        prefix: state.config.prefix.clone(),
        max_queue_size: state.config.max_queue_size,
        uptime_secs: state.started_at.elapsed().as_secs(),
        guild_count: state.guild_count.load(Ordering::Relaxed),
        active_voice_sessions,
        total_commands: state.total_commands.load(Ordering::Relaxed),
        total_tracks_played: state.total_tracks_played.load(Ordering::Relaxed),
        memory_mb: (memory_mb * 100.0).round() / 100.0,
        cpu_percent: (cpu_percent * 10.0).round() / 10.0,
        command_metrics: state.snapshot_command_metrics(),
        active_queues,
        recent_activities: state.recent_activities(),
    })
}

/// Handles `GET /api/health` for fast liveness checks.
pub async fn get_health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        uptime_secs: state.started_at.elapsed().as_secs(),
    })
}
