# PulseBeat — Discord Music Bot & Web Telemetry

A clean, memory-safe Discord music bot written in **Rust** (`Serenity` + `Songbird 0.6` with **DAVE E2EE** voice support + `Axum`) featuring interactive English Discord controls and a live English Web Analytics Dashboard.

## Commands

| Command | Description |
| :--- | :--- |
| `m/help` | Display the full list of commands and usage tips |
| `m/play <name/url>` | Play a song by keyword search or direct URL (or append to queue) |
| `m/stop` | Pause the currently playing track |
| `m/resume` | Resume playback of a paused track |
| `m/skip` | Skip the active song and advance to the next track |
| `m/loop [on\|off]` | Toggle or set infinite repeat for the currently playing track |
| `m/list` | Display the current server playback queue and durations |

Every player and queue message also attaches interactive English buttons (**Pause/Resume**, **Skip**, **Loop**, **Queue**, **Help**).

## Project Structure

```text
musicbot/
├── .env.example          # Environment configuration template
├── Cargo.toml            # Rust dependencies & release LTO profile
├── static/               # English Web Analytics Dashboard frontend
│   ├── index.html        # Telemetry layout & KPI cards
│   ├── styles.css        # Responsive dark studio styling
│   └── app.js            # Live polling, AbortController & Canvas RAM sparkline
└── src/
    ├── main.rs           # Entry point & graceful Ctrl+C resource cleanup
    ├── config/
    │   └── mod.rs        # Validated .env runtime settings
    ├── state/
    │   └── mod.rs        # Lock-free atomics, bounded ring buffers & PID monitor
    ├── audio/
    │   ├── mod.rs        # Concurrent voice join, pre-warmed queue control & Weak<T> cleanup
    │   ├── resolver.rs   # Fast InnerTube search, single-pass yt-dlp & bounded 48-slot cache
    │   └── track.rs      # Track metadata model & duration formatter
    ├── bot/
    │   ├── mod.rs        # Serenity client builder (max_messages = 0)
    │   ├── handler.rs    # Prefix parser, button router & empty-voice auto-leave
    │   ├── commands.rs   # Command & component execution logic
    │   └── ui.rs         # English Discord embeds & interactive button rows
    └── web/
        ├── mod.rs        # Axum HTTP router & static asset server
        └── routes.rs     # /api/stats & /api/health JSON endpoints
```

## Memory Leak Prevention Highlights

- **Zero Message Caching**: Serenity's gateway cache sets `max_messages = 0`, preventing RAM growth across busy text channels.
- **No `Arc` Reference Cycles**: Songbird track end/error listeners hold `Weak<AppState>` rather than `Arc<AppState>`.
- **Lazy Audio Streaming**: Audio is streamed in chunks on demand via `yt-dlp` without buffering full files into memory, and the bot joins voice **self-deafened** to avoid decoding incoming user RTP voice streams.
- **Automatic Guild & Voice Cleanup**: Track metadata is evicted immediately when a song ends or errors, guild entries are removed when empty, and the voice driver disconnects automatically when all listeners leave or after 3 minutes of idle inactivity.
- **Bounded Collections Everywhere**: Server queues enforce `MAX_QUEUE_SIZE`, the activity feed uses a fixed 40-item `VecDeque` ring buffer, and `sysinfo` refreshes strictly the current PID.

## Quick Start

1. **Prerequisites**: Ensure `yt-dlp` and `ffmpeg` are available in your `PATH`.
2. **Configure `.env`**:
   ```powershell
   Copy-Item .env.example .env
   ```
   Edit `.env` and set `DISCORD_TOKEN` from the [Discord Developer Portal](https://discord.com/developers/applications) (enable **Message Content Intent** under **Bot -> Privileged Gateway Intents**).
3. **Run**:
   ```powershell
   cargo run --release
   ```
4. **Open Web Analytics**: Visit `http://127.0.0.1:3000` in your browser. (If `DISCORD_TOKEN` is omitted, the app automatically starts in **Web Preview Mode** so you can inspect the dashboard right away.)
