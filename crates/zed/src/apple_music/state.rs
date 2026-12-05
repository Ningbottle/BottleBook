pub(crate) const MAX_METADATA_BYTES: usize = 4096;
#[cfg_attr(test, allow(dead_code))]
pub(crate) const ARTWORK_THUMB_MAX_PX: u32 = 256;
#[cfg_attr(test, allow(dead_code))]
pub(crate) const MAX_ARTWORK_THUMB_BYTES: usize = 256 * 1024;
pub(crate) const SCRIPT_FIELD_SEPARATOR: &str = "\x1f";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum PlaybackStatus {
    #[default]
    NotRunning,
    Launching,
    Stopped,
    Paused,
    Playing,
    PermissionDenied,
}

impl PlaybackStatus {
    pub(crate) fn status_label(self) -> &'static str {
        match self {
            Self::Playing => "正在播放",
            Self::Paused => "已暂停",
            Self::Stopped => "已停止",
            Self::Launching => "正在启动音乐…",
            Self::NotRunning => "音乐未启动",
            Self::PermissionDenied => "需要自动化权限",
        }
    }

    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Playing | Self::Paused)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TrackInfo {
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<f64>,
}

impl TrackInfo {
    pub(crate) fn artwork_key(&self) -> Option<String> {
        let name = self.name.trim();
        let album = self.album.trim();
        let artist = self.artist.trim();
        if name.is_empty() && album.is_empty() {
            return None;
        }
        if !album.is_empty() {
            Some(format!("{album}\x1f{artist}"))
        } else {
            Some(format!("{name}\x1f{artist}"))
        }
    }

    pub(crate) fn lyrics_key(&self) -> Option<String> {
        let name = self.name.trim();
        if name.is_empty() {
            return None;
        }
        let artist = self.artist.trim();
        let dur = self
            .duration_secs
            .filter(|s| s.is_finite() && *s > 0.0)
            .map_or(0_u64, |s| s.round() as u64);
        Some(format!("{name}\x1f{artist}\x1f{dur}"))
    }

    #[cfg(test)]
    pub(crate) fn subtitle(&self) -> String {
        let artist = self.artist.trim();
        let album = self.album.trim();
        match (artist.is_empty(), album.is_empty()) {
            (false, false) => format!("{artist} · {album}"),
            (false, true) => artist.to_owned(),
            (true, false) => album.to_owned(),
            (true, true) => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct MusicSnapshot {
    pub status: PlaybackStatus,
    pub track: Option<TrackInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MusicCommand {
    PlayPause,
    NextTrack,
    PreviousTrack,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct RawNotificationPayload {
    pub player_state: String,
    pub name: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<f64>,
}

pub(crate) fn clamp_metadata(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= MAX_METADATA_BYTES {
        return trimmed.to_owned();
    }
    let mut end = MAX_METADATA_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

pub(crate) fn parse_player_state(raw: &str) -> Option<PlaybackStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "playing" => Some(PlaybackStatus::Playing),
        "paused" => Some(PlaybackStatus::Paused),
        "stopped" => Some(PlaybackStatus::Stopped),
        _ => None,
    }
}

pub(crate) fn parse_notification_payload(payload: &RawNotificationPayload) -> MusicSnapshot {
    let status = parse_player_state(&payload.player_state).unwrap_or(PlaybackStatus::Stopped);
    if matches!(status, PlaybackStatus::Stopped | PlaybackStatus::NotRunning) {
        return MusicSnapshot {
            status,
            track: None,
        };
    }

    let name = payload.name.as_deref().map(clamp_metadata).unwrap_or_default();
    let artist = payload
        .artist
        .as_deref()
        .map(clamp_metadata)
        .unwrap_or_default();
    let album = payload
        .album
        .as_deref()
        .map(clamp_metadata)
        .unwrap_or_default();
    let duration_secs = payload
        .duration_ms
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| ms / 1000.0);

    let track = if name.is_empty() && artist.is_empty() && album.is_empty() {
        None
    } else {
        Some(TrackInfo {
            name,
            artist,
            album,
            duration_secs,
        })
    };

    MusicSnapshot { status, track }
}

pub(crate) fn parse_applescript_state(stdout: &str) -> Option<MusicSnapshot> {
    let trimmed = stdout.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split(SCRIPT_FIELD_SEPARATOR);
    let raw_state = parts.next()?;
    let status = parse_player_state(raw_state)?;
    if matches!(status, PlaybackStatus::Stopped | PlaybackStatus::NotRunning) {
        return Some(MusicSnapshot {
            status,
            track: None,
        });
    }

    let name = parts.next().map(clamp_metadata).unwrap_or_default();
    let artist = parts.next().map(clamp_metadata).unwrap_or_default();
    let album = parts.next().map(clamp_metadata).unwrap_or_default();
    let duration_secs = parts
        .next()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0);

    let track = if name.is_empty() && artist.is_empty() && album.is_empty() {
        None
    } else {
        Some(TrackInfo {
            name,
            artist,
            album,
            duration_secs,
        })
    };
    Some(MusicSnapshot { status, track })
}

pub(crate) fn is_automation_denied(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    stderr.contains("-1743")
        || lower.contains("not authorized to send apple events")
        || lower.contains("not permitted to send apple events")
}

pub(crate) fn format_duration(secs: f64) -> Option<String> {
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let total = secs.round() as u64;
    let minutes = total / 60;
    let seconds = total % 60;
    Some(format!("{minutes}:{seconds:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_distributed_notification_payloads() {
        let playing = parse_notification_payload(&RawNotificationPayload {
            player_state: "Playing".into(),
            name: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_ms: Some(269_000.0),
        });
        assert_eq!(playing.status, PlaybackStatus::Playing);
        let track = playing.track.expect("track");
        assert_eq!(track.name, "晴天");
        assert_eq!(track.subtitle(), "周杰伦 · 叶惠美");
        assert_eq!(track.duration_secs, Some(269.0));
        assert_eq!(track.artwork_key().as_deref(), Some("叶惠美\x1f周杰伦"));

        let stopped = parse_notification_payload(&RawNotificationPayload {
            player_state: "Stopped".into(),
            name: Some("遗留歌名".into()),
            artist: None,
            album: None,
            duration_ms: None,
        });
        assert_eq!(stopped.status, PlaybackStatus::Stopped);
        assert!(stopped.track.is_none());
    }

    #[test]
    fn parses_applescript_state_and_clamps_long_utf8_text() {
        let long_title = "歌".repeat(2000);
        let output = format!("paused\x1f{long_title}\x1f歌手\x1f\x1f195.5\n");
        let snapshot = parse_applescript_state(&output).expect("snapshot");
        assert_eq!(snapshot.status, PlaybackStatus::Paused);
        let track = snapshot.track.expect("track");
        assert!(track.name.len() <= MAX_METADATA_BYTES);
        assert_eq!(track.subtitle(), "歌手");
        assert_eq!(track.duration_secs, Some(195.5));
        assert!(track.artwork_key().is_some());
    }

    #[test]
    fn detects_apple_events_permission_errors() {
        assert!(is_automation_denied(
            "execution error: Not authorized to send Apple events to Music. (-1743)"
        ));
        assert!(!is_automation_denied("Music got an error: Connection is invalid."));
    }
}
