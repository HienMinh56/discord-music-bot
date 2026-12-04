const MAX_MEMORY_SAMPLES = 36;
const POLL_INTERVAL_MS = 2500;

const memorySeries = [];
let activeFetchController = null;

/**
 * Escapes untrusted text safely before inserting into HTML templates.
 */
function escapeHtml(raw) {
  const text = String(raw ?? "");
  return text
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
  if (totalSecs === null || totalSecs === undefined) {
    return "LIVE";
  }
  const safe = Math.max(0, Math.floor(Number(totalSecs) || 0));
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;

  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");
  if (forceHours || hours > 0) {
    const hh = String(hours).padStart(2, "0");
    return `${hh}:${mm}:${ss}`;
  }
  return `${mm}:${ss}`;
}

/**
 * Formats a Unix epoch timestamp (seconds) into local `HH:MM:SS`.
 */
function formatClockTime(epochSecs) {
  if (!epochSecs) return "--:--:--";
  const date = new Date(epochSecs * 1000);
  return date.toLocaleTimeString("en-US", { hour12: false });
}

/**
 * Pushes a memory reading into the bounded fixed-size history buffer.
 */
function pushMemorySample(memoryMb) {
  if (memorySeries.length >= MAX_MEMORY_SAMPLES) {
    memorySeries.shift();
  }
  memorySeries.push(memoryMb);
}

/**
 * Renders the smooth memory usage sparkline onto the HTML5 canvas without allocating DOM nodes.
 */
function drawMemoryChart() {
  const canvas = document.getElementById("memory-chart");
  if (!canvas) return;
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
  const width = rect.width;
  const height = rect.height;
  ctx.clearRect(0, 0, width, height);

  if (memorySeries.length === 0) {
    ctx.restore();
    return;
  }

  const minVal = Math.min(...memorySeries);
  const maxVal = Math.max(...memorySeries);
  document.getElementById("mem-min").textContent = `${minVal.toFixed(1)} MB`;
  document.getElementById("mem-peak").textContent = `${maxVal.toFixed(1)} MB`;

  const floor = Math.max(0, minVal - 4);
  const ceiling = Math.max(floor + 8, maxVal + 4);
  const span = ceiling - floor;

  // Draw subtle horizontal guide lines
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

  const points = memorySeries.map((val, idx) => {
    const ratioX = memorySeries.length === 1 ? 0.5 : idx / (memorySeries.length - 1);
    const ratioY = (val - floor) / span;
    return {
      x: padX + ratioX * plotW,
      y: padY + plotH - ratioY * plotH,
    };
  });

  // Area fill gradient
  const grad = ctx.createLinearGradient(0, padY, 0, height);
  grad.addColorStop(0, "rgba(34, 211, 238, 0.32)");
  grad.addColorStop(1, "rgba(99, 102, 241, 0.01)");

  ctx.beginPath();
  ctx.moveTo(points[0].x, height - padY);
  for (const pt of points) {
    ctx.lineTo(pt.x, pt.y);
  }
  ctx.lineTo(points[points.length - 1].x, height - padY);
  ctx.closePath();
  ctx.fillStyle = grad;
  ctx.fill();

  // Crisp stroke line
  ctx.beginPath();
  points.forEach((pt, i) => {
    if (i === 0) ctx.moveTo(pt.x, pt.y);
    else ctx.lineTo(pt.x, pt.y);
  });
  ctx.strokeStyle = "#22d3ee";
  ctx.lineWidth = 2.2;
  ctx.stroke();

  // Latest sample indicator dot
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
  const container = document.getElementById("command-bars");
  const entries = [
    { key: "play", label: `${prefix}play`, count: metrics.play || 0 },
    { key: "stop", label: `${prefix}stop`, count: metrics.stop || 0 },
    { key: "resume", label: `${prefix}resume`, count: metrics.resume || 0 },
    { key: "skip", label: `${prefix}skip`, count: metrics.skip || 0 },
    { key: "loop", label: `${prefix}loop`, count: metrics.loop || 0 },
    { key: "list", label: `${prefix}list`, count: metrics.list || 0 },
    { key: "help", label: `${prefix}help`, count: metrics.help || 0 },
  ];

  const maxCount = Math.max(1, ...entries.map((item) => item.count));
  container.innerHTML = entries
    .map((item) => {
      const pct = item.count === 0 ? 3 : Math.max(6, Math.round((item.count / maxCount) * 100));
      return `
        <div class="cmd-row">
          <div class="cmd-meta">
            <span class="cmd-name">${escapeHtml(item.label)}</span>
            <span class="cmd-count">${item.count.toLocaleString()} calls</span>
          </div>
          <div class="cmd-track">
            <div class="cmd-fill" style="width: ${pct}%"></div>
          </div>
        </div>
      `;
    })
    .join("");
}

/**
 * Renders active guild voice playback cards or a clean idle placeholder.
 */
function renderActiveQueues(queues, prefix) {
  const container = document.getElementById("queues-container");
  const badge = document.getElementById("active-count-badge");
  badge.textContent = `${queues.length} Active`;

  if (!queues || queues.length === 0) {
    container.innerHTML = `
      <div class="empty-box">
        <p>No active voice streams at the moment.</p>
        <p style="margin-top: 6px;">Join a Discord voice channel and run <code>${escapeHtml(prefix)}play &lt;song name or URL&gt;</code></p>
      </div>
    `;
    return;
  }

  container.innerHTML = queues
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

      const upcomingHtml =
        q.upcoming && q.upcoming.length > 0
          ? `<div class="upcoming-mini">
              <strong>Up Next (${q.upcoming.length}):</strong>
              ${q.upcoming
                .slice(0, 3)
                .map(
                  (item, idx) =>
                    `<span>${idx + 2}. ${escapeHtml(item.title)} (${formatSeconds(item.duration_secs)})</span>`
                )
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
              <div class="track-sub">
                ${escapeHtml(current.artist)} • ${progress} • Req. by ${escapeHtml(current.requested_by)}
              </div>
            </div>
          </div>
          ${upcomingHtml}
        </div>
      `;
    })
    .join("");
}

/**
 * Renders the bounded ring-buffer activity log.
 */
function renderActivities(items) {
  const container = document.getElementById("activity-container");
  if (!items || items.length === 0) {
    container.innerHTML = `<div class="empty-box">No activity events recorded yet.</div>`;
    return;
  }

  container.innerHTML = items
    .map(
      (entry) => `
      <div class="activity-item">
        <span class="act-time">${formatClockTime(entry.timestamp_secs)}</span>
        <div>
          <div class="act-head">
            <span class="act-action">${escapeHtml(entry.action)}</span>
            <span class="act-guild">• ${escapeHtml(entry.guild)}</span>
          </div>
          <p class="act-detail">${escapeHtml(entry.detail)}</p>
        </div>
      </div>
    `
    )
    .join("");
}

/**
 * Fetches `/api/stats` with abort protection and updates all telemetry views.
 */
async function fetchAndRenderStats() {
  if (activeFetchController) {
    activeFetchController.abort();
  }
  activeFetchController = new AbortController();

  try {
    const res = await fetch("/api/stats", {
      signal: activeFetchController.signal,
      headers: { Accept: "application/json" },
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();

    document.getElementById("bot-identity").textContent = data.bot_name;
    document.getElementById("bot-prefix").textContent = data.prefix;
    document.getElementById("queue-cap").textContent = data.max_queue_size;

    const pill = document.getElementById("status-pill");
    if (data.bot_online) {
      pill.className = "pill pill-online";
      pill.textContent = "Discord Connected";
    } else {
      pill.className = "pill pill-preview";
      pill.textContent = "Web Preview Mode";
    }

    document.getElementById("kpi-uptime").textContent = formatSeconds(data.uptime_secs, true);
    document.getElementById("kpi-guilds").textContent = data.guild_count.toLocaleString();
    document.getElementById("kpi-voice").textContent = data.active_voice_sessions.toLocaleString();
    document.getElementById("kpi-tracks").textContent = data.total_tracks_played.toLocaleString();
    document.getElementById("kpi-commands").textContent = data.total_commands.toLocaleString();
    document.getElementById("kpi-memory").textContent = `${data.memory_mb.toFixed(1)} MB`;
    document.getElementById("kpi-cpu").textContent = `CPU: ${data.cpu_percent.toFixed(1)}% • Bounded heap`;

    pushMemorySample(data.memory_mb);
    drawMemoryChart();
    renderCommandBars(data.prefix, data.command_metrics);
    renderActiveQueues(data.active_queues, data.prefix);
    renderActivities(data.recent_activities);

    document.getElementById("last-updated").textContent =
      `Last synced at ${new Date().toLocaleTimeString("en-US", { hour12: false })}`;
  } catch (err) {
    if (err.name === "AbortError") return;
    const pill = document.getElementById("status-pill");
    pill.className = "pill pill-offline";
    pill.textContent = "Server Unreachable";
  } finally {
    activeFetchController = null;
  }
}

/**
 * Bootstraps dashboard polling and responsive chart redraw listeners.
 */
function initDashboard() {
  document.getElementById("refresh-btn").addEventListener("click", () => {
    fetchAndRenderStats();
  });

  window.addEventListener("resize", () => {
    drawMemoryChart();
  });

  fetchAndRenderStats();
  setInterval(() => {
    if (!document.hidden) {
      fetchAndRenderStats();
    }
  }, POLL_INTERVAL_MS);
}

document.addEventListener("DOMContentLoaded", initDashboard);
