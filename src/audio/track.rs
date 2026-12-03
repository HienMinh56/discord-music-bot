use serde::Serialize;

/// Stores lightweight metadata for an audio track in a guild queue.
#[derive(Clone, Debug, Serialize)]
pub struct TrackInfo {
    pub title: String,
    pub artist: String,
    pub url: String,
    pub thumbnail: Option<String>,
    pub duration_secs: Option<u64>,
    pub requested_by: String,
}

/// Formats an optional duration in seconds into a clean `HH:MM:SS` or `MM:SS` string.
pub fn format_duration(duration_secs: Option<u64>) -> String {
    let Some(total) = duration_secs else {
        return "LIVE".to_string();
    };
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;

    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::format_duration;

    /// Verifies MM:SS, HH:MM:SS, and live stream duration formatting.
    #[test]
    fn formats_track_durations_accurately() {
        assert_eq!(format_duration(None), "LIVE");
        assert_eq!(format_duration(Some(0)), "00:00");
        assert_eq!(format_duration(Some(225)), "03:45");
        assert_eq!(format_duration(Some(3725)), "01:02:05");
    }
}
