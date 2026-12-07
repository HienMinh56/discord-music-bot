use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::json;
use songbird::input::core::io::MediaSource;
use songbird::input::{
    AudioStream, AudioStreamError, AuxMetadata, Compose, HttpRequest, Input, YoutubeDl,
    codecs::{get_codec_registry, get_probe},
};
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::audio::track::TrackInfo;

const YTDLP_BIN: &str = "yt-dlp";
const MAX_RESOLVE_CACHE: usize = 48;
const STREAM_CACHE_TTL: Duration = Duration::from_secs(20 * 60);
const YTDLP_HARD_TIMEOUT: Duration = Duration::from_secs(18);
const INNERTUBE_SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";

/// Caps concurrent `yt-dlp` child processes to prevent OS RAM spikes under burst traffic.
static YTDLP_SEMAPHORE: Semaphore = Semaphore::const_new(3);

/// Minimal subset of `yt-dlp -j` fields so `serde` skips heavy formats/subtitles with zero heap bloat.
#[derive(Deserialize)]
struct MinimalYtDlpJson {
    title: Option<String>,
    artist: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    webpage_url: Option<String>,
    original_url: Option<String>,
    thumbnail: Option<String>,
    duration: Option<f64>,
    url: String,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    protocol: Option<String>,
    http_headers: Option<HashMap<String, String>>,
}

/// Direct HTTP stream parameters extracted in a single pass for instant zero-spawn playback.
#[derive(Clone, Debug)]
pub struct DirectStreamSpec {
    pub stream_url: String,
    pub headers: HeaderMap,
    pub content_length: Option<u64>,
    pub is_hls: bool,
}

/// Cached resolution entry kept in a strictly bounded 48-slot ring buffer with 20-minute TTL.
#[derive(Clone)]
struct CachedResolveEntry {
    query_key: String,
    canonical_url: String,
    track: TrackInfo,
    stream: DirectStreamSpec,
    cached_at: Instant,
}

/// Thread-safe, fixed-capacity cache preventing repeated `yt-dlp` cold starts on popular tracks.
pub struct ResolveCache {
    entries: Mutex<VecDeque<CachedResolveEntry>>,
}

impl ResolveCache {
    /// Creates a pre-allocated bounded resolution cache (`48` entries maximum).
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::with_capacity(MAX_RESOLVE_CACHE)),
        }
    }

    /// Looks up a non-expired track and stream specification by normalized query or URL.
    pub fn get(&self, key: &str, requested_by: &str) -> Option<(TrackInfo, String, DirectStreamSpec)> {
        let mut guard = self.entries.lock().ok()?;
        guard.retain(|item| item.cached_at.elapsed() < STREAM_CACHE_TTL);

        let found = guard
            .iter()
            .find(|item| item.query_key == key || item.canonical_url == key)?;

        let mut track = found.track.clone();
        track.requested_by = requested_by.to_string();
        Some((track, found.canonical_url.clone(), found.stream.clone()))
    }

    /// Inserts a resolved track into the bounded ring buffer, evicting expired or oldest entries.
    pub fn put(&self, query_key: String, canonical_url: String, track: TrackInfo, stream: DirectStreamSpec) {
        let Ok(mut guard) = self.entries.lock() else {
            return;
        };
        guard.retain(|item| {
            item.cached_at.elapsed() < STREAM_CACHE_TTL && item.query_key != query_key
        });
        if guard.len() >= MAX_RESOLVE_CACHE {
            guard.pop_front();
        }
        guard.push_back(CachedResolveEntry {
            query_key,
            canonical_url,
            track,
            stream,
            cached_at: Instant::now(),
        });
    }

    /// Removes a specific cached entry if its CDN stream URL expired early.
    pub fn invalidate(&self, key: &str) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|item| item.query_key != key && item.canonical_url != key);
        }
    }

    /// Returns current entry count for unit-test capacity verification.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.lock().map(|g| g.len()).unwrap_or(0)
    }
}

/// Custom Songbird `Compose` implementation that streams directly over HTTP on play #1 without
/// spawning `yt-dlp` again, while transparently refreshing expired URLs on `m/loop`.
pub struct FastTrackComposer {
    client: Client,
    canonical_url: String,
    initial_stream: Option<DirectStreamSpec>,
}

impl FastTrackComposer {
    /// Creates a single-pass composer that consumes and frees `initial_stream` on first play.
    pub fn new(client: Client, canonical_url: String, initial_stream: DirectStreamSpec) -> Self {
        Self {
            client,
            canonical_url,
            initial_stream: Some(initial_stream),
        }
    }
}

#[async_trait]
impl Compose for FastTrackComposer {
    /// Synchronous creation is unsupported; Songbird invokes `create_async` instead.
    fn create(&mut self) -> Result<AudioStream<Box<dyn MediaSource>>, AudioStreamError> {
        Err(AudioStreamError::Unsupported)
    }

    /// Opens the pre-resolved HTTP stream immediately on play #1, or refreshes lazily on `m/loop`.
    async fn create_async(&mut self) -> Result<AudioStream<Box<dyn MediaSource>>, AudioStreamError> {
        if let Some(spec) = self.initial_stream.take()
            && !spec.is_hls
            && let Ok(stream) = open_http_stream(&self.client, spec).await
        {
            return Ok(stream);
        }

        if let Ok((_, _, refreshed)) = run_ytdlp_single_pass(&self.canonical_url, true, "").await
            && !refreshed.is_hls
        {
            return open_http_stream(&self.client, refreshed).await;
        }

        YoutubeDl::new(self.client.clone(), self.canonical_url.clone())
            .create_async()
            .await
    }

    /// Instructs Songbird to initialize this composer on the async Tokio runtime.
    fn should_create_async(&self) -> bool {
        true
    }

    /// Avoids spawning `yt-dlp` for metadata because `enqueue_with_preload` supplies duration directly.
    async fn aux_metadata(&mut self) -> Result<AuxMetadata, AudioStreamError> {
        Ok(AuxMetadata::default())
    }
}

/// Opens a range-capable Songbird HTTP byte stream from a resolved specification.
async fn open_http_stream(
    client: &Client,
    spec: DirectStreamSpec,
) -> Result<AudioStream<Box<dyn MediaSource>>, AudioStreamError> {
    let mut req = HttpRequest {
        client: client.clone(),
        request: spec.stream_url,
        headers: spec.headers,
        content_length: spec.content_length,
    };
    req.create_async().await
}

/// Resolves metadata + direct audio URL in one fast pass and optionally pre-probes the live stream.
pub async fn resolve_and_prepare_input(
    client: &Client,
    cache: &ResolveCache,
    raw_query: &str,
    requested_by: &str,
    prewarm_live_stream: bool,
) -> Result<(TrackInfo, Input)> {
    let trimmed = raw_query.trim();
    let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    let cache_key = if is_url {
        trimmed.to_string()
    } else {
        trimmed.to_lowercase()
    };

    if let Some((cached_info, canonical_url, cached_spec)) = cache.get(&cache_key, requested_by) {
        let input = Input::Lazy(Box::new(FastTrackComposer::new(
            client.clone(),
            canonical_url,
            cached_spec,
        )));
        if !prewarm_live_stream {
            return Ok((cached_info, input));
        }
        match input.make_playable_async(get_codec_registry(), get_probe()).await {
            Ok(ready) => return Ok((cached_info, ready)),
            Err(_) => cache.invalidate(&cache_key),
        }
    }

    let (target, target_is_url) = if is_url {
        (trimmed.to_string(), true)
    } else if let Some(watch_url) = fast_youtube_search_url(client, trimmed).await {
        (watch_url, true)
    } else {
        (trimmed.to_string(), false)
    };

    let (info, canonical_url, spec) =
        run_ytdlp_single_pass(&target, target_is_url, requested_by).await?;

    cache.put(cache_key, canonical_url.clone(), info.clone(), spec.clone());

    let input = Input::Lazy(Box::new(FastTrackComposer::new(
        client.clone(),
        canonical_url.clone(),
        spec,
    )));

    if !prewarm_live_stream {
        return Ok((info, input));
    }

    match input.make_playable_async(get_codec_registry(), get_probe()).await {
        Ok(ready) => Ok((info, ready)),
        Err(_) => Ok((info, YoutubeDl::new(client.clone(), canonical_url).into())),
    }
}

/// Queries YouTube's InnerTube JSON API and scans raw bytes for `videoId` with zero AST heap bloat.
async fn fast_youtube_search_url(client: &Client, query: &str) -> Option<String> {
    let payload = json!({
        "context": {
            "client": {
                "clientName": "WEB",
                "clientVersion": "2.20260101.00.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "query": query
    });

    let resp = client
        .post(INNERTUBE_SEARCH_URL)
        .timeout(Duration::from_millis(1400))
        .json(&payload)
        .send()
        .await
        .ok()?;

    if !resp.status().is_success() {
        return None;
    }

    let bytes = resp.bytes().await.ok()?;
    let video_id = extract_first_video_id_bytes(&bytes)?;
    Some(format!("https://www.youtube.com/watch?v={video_id}"))
}

/// Scans raw JSON bytes for the first `"videoRenderer"` -> `"videoId":"<11-char-id>"` without DOM allocation.
fn extract_first_video_id_bytes(bytes: &[u8]) -> Option<&str> {
    const RENDERER_MARKER: &[u8] = b"\"videoRenderer\"";
    const ID_KEY: &[u8] = b"\"videoId\"";

    let mut cursor = bytes;
    while let Some(r_pos) = find_subslice(cursor, RENDERER_MARKER) {
        cursor = &cursor[r_pos + RENDERER_MARKER.len()..];
        let window = &cursor[..cursor.len().min(512)];
        if let Some(k_pos) = find_subslice(window, ID_KEY) {
            let after_key = &window[k_pos + ID_KEY.len()..];
            if let Some(q_start) = after_key.iter().position(|&b| b == b'"') {
                let id_slice = after_key.get(q_start + 1..q_start + 12)?;
                if after_key.get(q_start + 12) == Some(&b'"')
                    && id_slice
                        .iter()
                        .all(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                {
                    return std::str::from_utf8(id_slice).ok();
                }
            }
        }
    }
    None
}

/// Fast byte-slice substring finder.
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Executes `yt-dlp` under concurrency semaphore, `kill_on_drop`, and a hard timeout.
async fn run_ytdlp_single_pass(
    target: &str,
    is_url: bool,
    requested_by: &str,
) -> Result<(TrackInfo, String, DirectStreamSpec)> {
    let _permit = YTDLP_SEMAPHORE
        .acquire()
        .await
        .map_err(|_| anyhow!("Resolver semaphore closed."))?;

    let query_arg = if is_url {
        target.to_string()
    } else {
        format!("ytsearch1:{target}")
    };

    let args = [
        "-j",
        &query_arg,
        "-f",
        "ba[acodec=opus][protocol^=http]/ba[abr>0][vcodec=none][protocol^=http]/ba[abr>0][vcodec=none]/best",
        "--no-playlist",
        "--no-warnings",
        "--socket-timeout",
        "10",
    ];

    let child_fut = Command::new(YTDLP_BIN)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();

    let output = tokio::time::timeout(YTDLP_HARD_TIMEOUT, child_fut)
        .await
        .map_err(|_| anyhow!("yt-dlp timed out while resolving '{target}'."))?
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                anyhow!("`yt-dlp` executable not found in PATH.")
            } else {
                anyhow!("Failed to launch yt-dlp: {err}")
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let err_line = stderr
            .lines()
            .rev()
            .find(|line| line.contains("ERROR:"))
            .or_else(|| stderr.lines().rev().find(|line| !line.trim().is_empty()))
            .unwrap_or("unknown extractor error");
        return Err(anyhow!("yt-dlp could not extract track: {err_line}"));
    }

    let first_json_line = output
        .stdout
        .split(|&b| b == b'\n')
        .find(|line| !line.trim_ascii().is_empty())
        .ok_or_else(|| anyhow!("No matching track found for '{target}'."))?;

    let parsed: MinimalYtDlpJson = serde_json::from_slice(first_json_line)
        .map_err(|err| anyhow!("Invalid extractor JSON output: {err}"))?;
    drop(output);

    let canonical_url = parsed
        .webpage_url
        .or(parsed.original_url)
        .unwrap_or_else(|| target.to_string());

    let info = TrackInfo {
        title: parsed
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| target.to_string()),
        artist: parsed
            .artist
            .or(parsed.channel)
            .or(parsed.uploader)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Unknown Artist".to_string()),
        url: canonical_url.clone(),
        thumbnail: parsed.thumbnail,
        duration_secs: parsed
            .duration
            .filter(|&d| d.is_finite() && d > 0.0)
            .map(|d| d.round() as u64),
        requested_by: requested_by.to_string(),
    };

    let mut headers = HeaderMap::new();
    if let Some(raw_headers) = parsed.http_headers {
        for (k, v) in raw_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                headers.insert(name, val);
            }
        }
    }

    let is_hls = parsed
        .protocol
        .as_deref()
        .is_some_and(|proto| proto.contains("m3u8"));

    let spec = DirectStreamSpec {
        stream_url: parsed.url,
        headers,
        content_length: parsed.filesize.or(parsed.filesize_approx),
        is_hls,
    };

    Ok((info, canonical_url, spec))
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderMap;

    use super::{
        DirectStreamSpec, MAX_RESOLVE_CACHE, ResolveCache, extract_first_video_id_bytes,
    };
    use crate::audio::track::TrackInfo;

    /// Verifies bounded `ResolveCache` never grows past `MAX_RESOLVE_CACHE` entries.
    #[test]
    fn enforces_resolve_cache_capacity() {
        let cache = ResolveCache::new();
        for i in 0..(MAX_RESOLVE_CACHE + 20) {
            let track = TrackInfo {
                title: format!("Song {i}"),
                artist: "Artist".to_string(),
                url: format!("https://youtube.com/watch?v=id{i:09}"),
                thumbnail: None,
                duration_secs: Some(200),
                requested_by: "UserA".to_string(),
            };
            let spec = DirectStreamSpec {
                stream_url: "https://cdn.example/audio.webm".to_string(),
                headers: HeaderMap::new(),
                content_length: Some(1024),
                is_hls: false,
            };
            cache.put(format!("song {i}"), track.url.clone(), track, spec);
        }

        assert_eq!(cache.len(), MAX_RESOLVE_CACHE);
        let hit = cache.get(&format!("song {}", MAX_RESOLVE_CACHE + 5), "UserB");
        assert_eq!(hit.unwrap().0.requested_by, "UserB");
    }

    /// Verifies zero-allocation byte scanning of the first 11-char videoId from InnerTube JSON.
    #[test]
    fn extracts_video_id_from_raw_innertube_bytes() {
        let raw = br#"{"contents":{"videoRenderer":{"videoId":"TCd6PfxOy0Y","title":{}}}}"#;
        assert_eq!(extract_first_video_id_bytes(raw), Some("TCd6PfxOy0Y"));
    }
}
