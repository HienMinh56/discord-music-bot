const MAX_MEMORY_SAMPLES = 36;
const POLL_INTERVAL_MS = 2500;

const memorySeries = [];
let activeFetchController = null;
let els = null;

/**
 * Escapes untrusted text safely before inserting into HTML templates.
 */
function escapeHtml(raw) {
  return String(raw ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

/**
 * Formats a duration in seconds into `HH:MM:SS` or `MM:SS`.
 */
function formatSeconds(totalSecs, forceHours = false) {
  if (totalSecs === null || totalSecs === undefined) return "LIVE";
  const safe = Math.max(0, Math.floor(Number(totalSecs) || 0));
  const hours = Math.floor(safe / 3600);
  const mins = String(Math.floor((safe % 3600) / 60)).padStart(2, "0");
  const secs = String(safe % 60).padStart(2, "0");

  return forceHours || hours > 0
    ? `${String(hours).padStart(2, "0")}:${mins}:${secs}`
    : `${mins}:${secs}`;
}

/**
 * Formats a Unix epoch timestamp (seconds) into local `HH:MM:SS`.
 */
function formatClockTime(epochSecs) {
  return epochSecs
    ? new Date(epochSecs * 1000).toLocaleTimeString("en-US", { hour12: false })
    : "--:--:--";
}

/**
 * Pushes a memory reading into the bounded fixed-size history buffer.
 */
function pushMemorySample(memoryMb) {
  if (memorySeries.length >= MAX_MEMORY_SAMPLES) memorySeries.shift();
  memorySeries.push(memoryMb);
}

/**
 * Renders the smooth memory usage sparkline onto the HTML5 canvas without allocating DOM nodes.
 */
function drawMemoryChart() {
  const canvas = els?.chart;
  if (!canvas || memorySeries.length === 0) return;

  const ctx = canvas.getContext("2d");
  const dpr = window.devicePixelRatio || 1;
  const rect = canvas.getBoundingClientRect();
  const targetW = Math.max(1, Math.floor(rect.width * dpr));
  const targetH = Math.max(1, Math.floor(rect.height * dpr));

  if (canvas.width !== targetW || canvas.height !== targetH) {
    canvas.width = targetW;
    canvas.height = targetH;
  }

  ctx.save();
  ctx.scale(dpr, dpr);
  const { width, height } = rect;
  ctx.clearRect(0, 0, width, height);

  const minVal = Math.min(...memorySeries);
  const maxVal = Math.max(...memorySeries);
  els.memMin.textContent = `${minVal.toFixed(1)} MB`;
  els.memPeak.textContent = `${maxVal.toFixed(1)} MB`;

  const floor = Math.max(0, minVal - 4);
  const span = Math.max(floor + 8, maxVal + 4) - floor;

  ctx.strokeStyle = "rgba(148, 163, 184, 0.1)";
  ctx.lineWidth = 1;
  for (let i = 1; i <= 3; i += 1) {
    const y = (height / 4) * i;
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(width, y);
    ctx.stroke();
  }

  const padX = 8;
  const padY = 14;
  const plotW = Math.max(1, width - padX * 2);
  const plotH = Math.max(1, height - padY * 2);

  const points = memorySeries.map((val, idx) => ({
    x: padX + (memorySeries.length === 1 ? 0.5 : idx / (memorySeries.length - 1)) * plotW,
    y: padY + plotH - ((val - floor) / span) * plotH,
  }));

  const grad = ctx.createLinearGradient(0, padY, 0, height);
  grad.addColorStop(0, "rgba(34, 211, 238, 0.32)");
  grad.addColorStop(1, "rgba(99, 102, 241, 0.01)");

  ctx.beginPath();
  ctx.moveTo(points[0].x, height - padY);
  for (const pt of points) ctx.lineTo(pt.x, pt.y);
  ctx.lineTo(points[points.length - 1].x, height - padY);
  ctx.closePath();
  ctx.fillStyle = grad;
  ctx.fill();

  ctx.beginPath();
  points.forEach((pt, i) => (i === 0 ? ctx.moveTo(pt.x, pt.y) : ctx.lineTo(pt.x, pt.y)));
  ctx.strokeStyle = "#22d3ee";
  ctx.lineWidth = 2.2;
  ctx.stroke();

  const last = points[points.length - 1];
  ctx.beginPath();
  ctx.arc(last.x, last.y, 4, 0, Math.PI * 2);
  ctx.fillStyle = "#a5f3fc";
  ctx.fill();
  ctx.restore();
}

/**
 * Updates the horizontal command usage distribution bars.
 */
function renderCommandBars(prefix, metrics) {
  const entries = ["play", "stop", "resume", "skip", "loop", "list", "help"].map((key) => ({
    label: `${prefix}${key}`,
    count: metrics[key] || 0,
  }));

  const maxCount = Math.max(1, ...entries.map((item) => item.count));
  els.commandBars.innerHTML = entries
    .map(({ label, count }) => {
      const pct = count === 0 ? 3 : Math.max(6, Math.round((count / maxCount) * 100));
      return `
        <div class="cmd-row">
          <div class="cmd-meta">
            <span class="cmd-name">${escapeHtml(label)}</span>
            <span class="cmd-count">${count.toLocaleString()} calls</span>
          </div>
          <div class="cmd-track"><div class="cmd-fill" style="width: ${pct}%"></div></div>
        </div>`;
    })
    .join("");
}

/**
 * Renders active guild voice playback cards or a clean idle placeholder.
 */
function renderActiveQueues(queues, prefix) {
  els.activeBadge.textContent = `${queues.length} Active`;
  if (!queues.length) {
    els.queues.innerHTML = `
      <div class="empty-box">
        <p>No active voice streams at the moment.</p>
        <p style="margin-top: 6px;">Join a Discord voice channel and run <code>${escapeHtml(prefix)}play &lt;song name or URL&gt;</code></p>
      </div>`;
    return;
  }

  els.queues.innerHTML = queues
    .map((q) => {
      const current = q.now_playing;
      if (!current) return "";

      const statusClass = q.is_paused ? "state-paused" : "state-playing";
      const baseState = q.is_paused ? "Paused" : "Playing";
      const statusLabel = q.is_looping ? `${baseState} • 🔁 Loop` : baseState;
      const progress = `${formatSeconds(q.position_secs)} / ${formatSeconds(current.duration_secs)}`;
      const thumbHtml = current.thumbnail
        ? `<img class="track-thumb" src="${escapeHtml(current.thumbnail)}" alt="Cover" loading="lazy" />`
        : `<div class="track-thumb"></div>`;
      const titleHtml = current.url
        ? `<a class="track-title" href="${escapeHtml(current.url)}" target="_blank" rel="noopener noreferrer">${escapeHtml(current.title)}</a>`
        : `<span class="track-title">${escapeHtml(current.title)}</span>`;
      const upcomingHtml = q.upcoming?.length
        ? `<div class="upcoming-mini">
            <strong>Up Next (${q.upcoming.length}):</strong>
            ${q.upcoming
              .slice(0, 3)
              .map((t, i) => `<span>${i + 2}. ${escapeHtml(t.title)} (${formatSeconds(t.duration_secs)})</span>`)
              .join("")}
          </div>`
        : "";

      return `
        <div class="queue-card">
          <div class="queue-top">
            <span class="guild-title">${escapeHtml(q.guild_name)}</span>
            <span class="state-tag ${statusClass}">${statusLabel}</span>
          </div>
          <div class="now-playing-row">
            ${thumbHtml}
            <div class="track-info">
              ${titleHtml}
              <div class="track-sub">${escapeHtml(current.artist)} • ${progress} • Req. by ${escapeHtml(current.requested_by)}</div>
            </div>
          </div>
          ${upcomingHtml}
        </div>`;
    })
    .join("");
}

/**
 * Renders the bounded ring-buffer activity log.
 */
function renderActivities(items) {
  if (!items?.length) {
    els.activity.innerHTML = `<div class="empty-box">No activity events recorded yet.</div>`;
    return;
  }
  els.activity.innerHTML = items
    .map(
      (e) => `
      <div class="activity-item">
        <span class="act-time">${formatClockTime(e.timestamp_secs)}</span>
        <div>
          <div class="act-head">
            <span class="act-action">${escapeHtml(e.action)}</span>
            <span class="act-guild">• ${escapeHtml(e.guild)}</span>
          </div>
          <p class="act-detail">${escapeHtml(e.detail)}</p>
        </div>
      </div>`
    )
    .join("");
}

/**
 * Fetches `/api/stats` with abort protection and updates cached telemetry DOM nodes.
 */
async function fetchAndRenderStats() {
  if (activeFetchController) activeFetchController.abort();
  activeFetchController = new AbortController();

  try {
    const res = await fetch("/api/stats", {
      signal: activeFetchController.signal,
      headers: { Accept: "application/json" },
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();

    els.identity.textContent = data.bot_name;
    els.prefix.textContent = data.prefix;
    els.queueCap.textContent = data.max_queue_size;

    els.statusPill.className = data.bot_online ? "pill pill-online" : "pill pill-preview";
    els.statusPill.textContent = data.bot_online ? "Discord Connected" : "Web Preview Mode";

    els.uptime.textContent = formatSeconds(data.uptime_secs, true);
    els.guilds.textContent = data.guild_count.toLocaleString();
    els.voice.textContent = data.active_voice_sessions.toLocaleString();
    els.tracks.textContent = data.total_tracks_played.toLocaleString();
    els.commands.textContent = data.total_commands.toLocaleString();
    els.memory.textContent = `${data.memory_mb.toFixed(1)} MB`;
    els.cpu.textContent = `CPU: ${data.cpu_percent.toFixed(1)}% • Bounded heap`;

    pushMemorySample(data.memory_mb);
    drawMemoryChart();
    renderCommandBars(data.prefix, data.command_metrics);
    renderActiveQueues(data.active_queues, data.prefix);
    renderActivities(data.recent_activities);

    els.lastUpdated.textContent =
      `Last synced at ${new Date().toLocaleTimeString("en-US", { hour12: false })}`;
  } catch (err) {
    if (err.name === "AbortError") return;
    els.statusPill.className = "pill pill-offline";
    els.statusPill.textContent = "Server Unreachable";
  } finally {
    activeFetchController = null;
  }
}

/**
 * Caches DOM element references once and starts periodic telemetry polling.
 */
function initDashboard() {
  els = {
    identity: document.getElementById("bot-identity"),
    prefix: document.getElementById("bot-prefix"),
    queueCap: document.getElementById("queue-cap"),
    statusPill: document.getElementById("status-pill"),
    uptime: document.getElementById("kpi-uptime"),
    guilds: document.getElementById("kpi-guilds"),
    voice: document.getElementById("kpi-voice"),
    tracks: document.getElementById("kpi-tracks"),
    commands: document.getElementById("kpi-commands"),
    memory: document.getElementById("kpi-memory"),
    cpu: document.getElementById("kpi-cpu"),
    memMin: document.getElementById("mem-min"),
    memPeak: document.getElementById("mem-peak"),
    chart: document.getElementById("memory-chart"),
    commandBars: document.getElementById("command-bars"),
    activeBadge: document.getElementById("active-count-badge"),
    queues: document.getElementById("queues-container"),
    activity: document.getElementById("activity-container"),
    lastUpdated: document.getElementById("last-updated"),
  };

  document.getElementById("refresh-btn").addEventListener("click", fetchAndRenderStats);
  window.addEventListener("resize", drawMemoryChart);

  fetchAndRenderStats();
  setInterval(() => {
    if (!document.hidden) fetchAndRenderStats();
  }, POLL_INTERVAL_MS);
}

document.addEventListener("DOMContentLoaded", initDashboard);
