use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use futures::AsyncReadExt as _;
use http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, Method, RedirectPolicy, Request, StatusCode, Url,
};
use serde::Deserialize;

pub(crate) const MAX_LOCAL_LYRICS_BYTES: usize = 32 * 1024;
const MAX_LRCLIB_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_LYRIC_LINES: usize = 400;
const MAX_LYRIC_LINE_BYTES: usize = 256;
const LRCLIB_TIMEOUT: Duration = Duration::from_secs(6);
const LRCLIB_DURATION_TOLERANCE_SECS: f64 = 2.0;
const LRCLIB_GET_URL: &str = "https://lrclib.net/api/get";
const LRCLIB_SEARCH_URL: &str = "https://lrclib.net/api/search";
// Open-source public lyrics service (https://lrclib.net, MIT); no login required.
const LRCLIB_USER_AGENT: &str = "BottleBook/1.29.2 (https://lrclib.net)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LyricLine {
    pub time_ms: u32,
    pub text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum LyricsData {
    #[default]
    Empty,
    Instrumental,
    Plain(Vec<Arc<str>>),
    Synced(Vec<LyricLine>),
}

impl LyricsData {
    pub(crate) fn is_synced(&self) -> bool {
        matches!(self, Self::Synced(_))
    }

    pub(crate) fn has_visible_content(&self) -> bool {
        !matches!(self, Self::Empty)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum LyricsState {
    #[default]
    Idle,
    Loading,
    Ready(LyricsData),
    Unavailable,
}

#[cfg(test)]
impl LyricsState {
    pub(crate) fn retained_bytes(&self) -> usize {
        match self {
            Self::Idle | Self::Loading | Self::Unavailable => 0,
            Self::Ready(LyricsData::Empty | LyricsData::Instrumental) => 0,
            Self::Ready(LyricsData::Plain(lines)) => {
                lines.capacity() * std::mem::size_of::<Arc<str>>()
                    + lines.iter().map(|s| s.len()).sum::<usize>()
            }
            Self::Ready(LyricsData::Synced(lines)) => {
                lines.capacity() * std::mem::size_of::<LyricLine>()
                    + lines.iter().map(|l| l.text.len()).sum::<usize>()
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibRecord {
    track_name: Option<String>,
    artist_name: Option<String>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    duration: Option<f64>,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

pub(crate) fn clamp_line(raw: &str) -> Option<Arc<str>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_LYRIC_LINE_BYTES {
        return Some(Arc::from(trimmed));
    }
    let mut end = MAX_LYRIC_LINE_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let slice = trimmed[..end].trim_end();
    (!slice.is_empty()).then(|| Arc::from(slice))
}

pub(crate) fn parse_lyrics_text(raw: &str) -> LyricsData {
    let mut offset_ms: i32 = 0;
    let mut synced = Vec::new();
    let mut plain = Vec::new();
    let mut saw_timestamp = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(parsed_offset) = parse_offset_tag(line) {
            offset_ms = parsed_offset;
            continue;
        }
        if is_metadata_tag(line) {
            continue;
        }

        let (timestamps, rest) = split_lrc_timestamps(line);
        if !timestamps.is_empty() {
            saw_timestamp = true;
            if let Some(text) = clamp_line(rest) {
                for base_ms in timestamps {
                    if synced.len() >= MAX_LYRIC_LINES {
                        break;
                    }
                    let adjusted = base_ms.saturating_add_signed(offset_ms);
                    synced.push(LyricLine {
                        time_ms: adjusted,
                        text: text.clone(),
                    });
                }
            }
        } else if plain.len() < MAX_LYRIC_LINES
            && let Some(text) = clamp_line(line)
        {
            plain.push(text);
        }
    }

    if !synced.is_empty() {
        synced.sort_by_key(|line| line.time_ms);
        synced.truncate(MAX_LYRIC_LINES);
        LyricsData::Synced(synced)
    } else if saw_timestamp {
        LyricsData::Instrumental
    } else if !plain.is_empty() {
        LyricsData::Plain(plain)
    } else {
        LyricsData::Empty
    }
}

fn parse_offset_tag(line: &str) -> Option<i32> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    let (key, val) = inner.split_once(':')?;
    if !key.trim().eq_ignore_ascii_case("offset") {
        return None;
    }
    val.trim().parse::<i32>().ok().map(|v| v.clamp(-60_000, 60_000))
}

fn is_metadata_tag(line: &str) -> bool {
    let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    let Some((key, _)) = inner.split_once(':') else {
        return false;
    };
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "ti" | "ar" | "al" | "au" | "by" | "re" | "ve" | "length" | "id" | "la"
    )
}

fn split_lrc_timestamps(mut rest: &str) -> (Vec<u32>, &str) {
    let mut times = Vec::new();
    while let Some(after_open) = rest.strip_prefix('[') {
        let Some((tag, tail)) = after_open.split_once(']') else {
            break;
        };
        let Some(ms) = parse_timestamp_ms(tag) else {
            break;
        };
        times.push(ms);
        rest = tail;
    }
    (times, rest)
}

fn parse_timestamp_ms(tag: &str) -> Option<u32> {
    let (mins_str, sec_part) = tag.trim().split_once(':')?;
    let mins: u32 = mins_str.trim().parse().ok()?;
    if mins > 999 {
        return None;
    }
    let (secs_str, frac_str) = match sec_part.split_once(['.', ':']) {
        Some((s, f)) => (s, Some(f)),
        None => (sec_part, None),
    };
    let secs: u32 = secs_str.trim().parse().ok()?;
    if secs >= 60 {
        return None;
    }
    let frac_ms = match frac_str {
        None => 0,
        Some(f) if f.len() == 1 => f.parse::<u32>().ok()? * 100,
        Some(f) if f.len() == 2 => f.parse::<u32>().ok()? * 10,
        Some(f) if f.len() >= 3 => f.get(..3)?.parse::<u32>().ok()?,
        Some(_) => return None,
    };
    mins.checked_mul(60_000)?
        .checked_add(secs * 1_000)?
        .checked_add(frac_ms)
}

pub(crate) fn active_line_index_at(lines: &[LyricLine], elapsed_ms: u32) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let next_idx = lines.partition_point(|line| line.time_ms <= elapsed_ms);
    next_idx.checked_sub(1)
}

pub(crate) fn delay_until_next_line(lines: &[LyricLine], elapsed_ms: u32) -> Option<Duration> {
    let next_idx = lines.partition_point(|line| line.time_ms <= elapsed_ms);
    let next = lines.get(next_idx)?;
    let diff_ms = u64::from(next.time_ms.saturating_sub(elapsed_ms)).max(16);
    Some(Duration::from_millis(diff_ms))
}

pub(crate) async fn fetch_lrclib_lyrics(
    http: Arc<dyn HttpClient>,
    track_name: &str,
    artist_name: &str,
    duration_secs: Option<f64>,
) -> Option<LyricsData> {
    let track = track_name.trim();
    let artist = artist_name.trim();
    if track.is_empty() || artist.is_empty() {
        return None;
    }

    let mut plain_fallback = None;
    let exact_url = build_get_url(track, artist, duration_secs)?;
    if let Some(body) = get_bounded_json(&http, exact_url).await.ok()?
        && let Ok(record) = serde_json::from_slice::<LrclibRecord>(&body)
    {
        match decode_lrclib_record(record) {
            data @ (LyricsData::Synced(_) | LyricsData::Instrumental) => return Some(data),
            data @ LyricsData::Plain(_) => plain_fallback = Some(data),
            LyricsData::Empty => {}
        }
    }

    let Some(search_url) = Url::parse_with_params(
        LRCLIB_SEARCH_URL,
        &[("track_name", track), ("artist_name", artist)],
    )
    .ok() else {
        return plain_fallback;
    };
    let Ok(Some(body)) = get_bounded_json(&http, search_url).await else {
        return plain_fallback;
    };
    let Ok(records) = serde_json::from_slice::<Vec<LrclibRecord>>(&body) else {
        return plain_fallback;
    };
    match select_best_search_record(records, track, artist, duration_secs) {
        Some(data) if data.is_synced() || plain_fallback.is_none() => Some(data),
        _ => plain_fallback,
    }
}

fn build_get_url(track: &str, artist: &str, duration_secs: Option<f64>) -> Option<Url> {
    let valid_duration = duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d.round() as u64)
        .filter(|dur| (1..=3600).contains(dur));
    match valid_duration {
        Some(secs) => {
            let dur = secs.to_string();
            Url::parse_with_params(
                LRCLIB_GET_URL,
                &[
                    ("track_name", track),
                    ("artist_name", artist),
                    ("duration", dur.as_str()),
                ],
            )
            .ok()
        }
        None => Url::parse_with_params(
            LRCLIB_GET_URL,
            &[("track_name", track), ("artist_name", artist)],
        )
        .ok(),
    }
}

async fn get_bounded_json(http: &Arc<dyn HttpClient>, url: Url) -> Result<Option<Vec<u8>>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url.as_str())
        .header("User-Agent", LRCLIB_USER_AGENT)
        .header("Accept", "application/json")
        .follow_redirects(RedirectPolicy::NoFollow)
        .timeout(LRCLIB_TIMEOUT)
        .body(AsyncBody::empty())?;
    let mut response = http.send(request).await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    ensure!(response.status().is_success(), "LRCLIB: {}", response.status());
    let mut bytes = Vec::new();
    response
        .body_mut()
        .take((MAX_LRCLIB_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_LRCLIB_RESPONSE_BYTES,
        "LRCLIB: invalid response size"
    );
    Ok(Some(bytes))
}

fn decode_lrclib_record(record: LrclibRecord) -> LyricsData {
    if record.instrumental {
        return LyricsData::Instrumental;
    }
    if let Some(synced) = record.synced_lyrics.as_deref() {
        let parsed = parse_lyrics_text(synced);
        if parsed.has_visible_content() {
            return parsed;
        }
    }
    if let Some(plain) = record.plain_lyrics.as_deref() {
        return parse_lyrics_text(plain);
    }
    LyricsData::Empty
}

fn select_best_search_record(
    records: Vec<LrclibRecord>,
    track: &str,
    artist: &str,
    target_duration: Option<f64>,
) -> Option<LyricsData> {
    let target = target_duration.filter(|d| d.is_finite() && *d > 0.0);
    let track = track.to_lowercase();
    let artist = artist.to_lowercase();
    let mut best: Option<(u8, i64, LyricsData)> = None;
    for record in records {
        if record.track_name.as_ref().is_none_or(|name| name.trim().to_lowercase() != track)
            || record.artist_name.as_ref().is_none_or(|name| name.trim().to_lowercase() != artist)
        {
            continue;
        }
        let delta = match (target, record.duration.filter(|d| d.is_finite() && *d > 0.0)) {
            (Some(exp), Some(got)) => {
                let diff = (exp - got).abs();
                if diff > LRCLIB_DURATION_TOLERANCE_SECS {
                    continue;
                }
                (diff * 1000.0).round() as i64
            }
            (Some(_), None) => continue,
            (None, _) => 0,
        };
        let data = decode_lrclib_record(record);
        if !data.has_visible_content() {
            continue;
        }
        let rank = match &data {
            LyricsData::Synced(_) => 0,
            LyricsData::Plain(_) => 1,
            LyricsData::Instrumental => 2,
            LyricsData::Empty => continue,
        };
        if best
            .as_ref()
            .is_none_or(|(best_rank, best_delta, _)| (rank, delta) < (*best_rank, *best_delta))
        {
            best = Some((rank, delta, data));
        }
    }
    best.map(|(_, _, data)| data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synced_stacked_offset_and_plain_lyrics() {
        let lrc = "[ti:晴天]\n[ar:周杰伦]\n[offset:+200]\n[00:12.30]故事的小黄花\n[00:18.00][00:42.50]从出生那年就飘着\n";
        let LyricsData::Synced(lines) = parse_lyrics_text(lrc) else {
            panic!("expected synced lyrics");
        };
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].time_ms, 12_500);
        assert_eq!(&*lines[0].text, "故事的小黄花");
        assert_eq!(lines[1].time_ms, 18_200);
        assert_eq!(lines[2].time_ms, 42_700);
        assert_eq!(active_line_index_at(&lines, 5_000), None);
        assert_eq!(active_line_index_at(&lines, 12_500), Some(0));
        assert_eq!(active_line_index_at(&lines, 25_000), Some(1));
        assert_eq!(
            delay_until_next_line(&lines, 12_500),
            Some(Duration::from_millis(5_700))
        );
        assert_eq!(delay_until_next_line(&lines, 50_000), None);

        let plain = parse_lyrics_text("第一行歌词\n\n第二行歌词");
        assert_eq!(
            plain,
            LyricsData::Plain(vec![Arc::from("第一行歌词"), Arc::from("第二行歌词")])
        );
    }

    #[test]
    fn handles_malformed_tags_empty_input_and_utf8_clamping() {
        assert_eq!(parse_lyrics_text("   \n\t\n"), LyricsData::Empty);
        assert_eq!(parse_timestamp_ms("00:12.1词"), None);
        assert_eq!(
            parse_lyrics_text("[00:10.00]   \n[00:20.00]"),
            LyricsData::Instrumental
        );

        let long_cjk = "词".repeat(200);
        let parsed = parse_lyrics_text(&format!("[00:99.00]非法秒数\n[01:02.5]{long_cjk}"));
        let LyricsData::Synced(lines) = parsed else {
            panic!("expected synced line");
        };
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].time_ms, 62_500);
        assert!(lines[0].text.len() <= MAX_LYRIC_LINE_BYTES);
    }

    #[gpui::test]
    async fn rejects_oversized_lrclib_payload_and_handles_instrumental(
        _cx: &mut gpui::TestAppContext,
    ) {
        let oversized = "x".repeat(MAX_LRCLIB_RESPONSE_BYTES + 128);
        let fake_oversized = http_client::FakeHttpClient::create(move |_| {
            let body = oversized.clone();
            async move {
                Ok(http_client::Response::builder()
                    .status(200)
                    .body(http_client::AsyncBody::from(body))
                    .unwrap())
            }
        });
        assert!(
            fetch_lrclib_lyrics(fake_oversized, "Song", "Artist", Some(180.0))
                .await
                .is_none()
        );

        let fake_inst = http_client::FakeHttpClient::create(|_| async move {
            Ok(http_client::Response::builder()
                .status(200)
                .body(http_client::AsyncBody::from(
                    r#"{"instrumental":true,"duration":180.0}"#,
                ))
                .unwrap())
        });
        assert_eq!(
            fetch_lrclib_lyrics(fake_inst, "Intro", "Artist", Some(180.0)).await,
            Some(LyricsData::Instrumental)
        );

        assert!(
            !build_get_url("Song", "Artist", Some(0.2))
                .unwrap()
                .as_str()
                .contains("duration=")
        );
        assert!(
            !build_get_url("Song", "Artist", Some(4_200.0))
                .unwrap()
                .as_str()
                .contains("duration=")
        );

        let fake_upgrade = http_client::FakeHttpClient::create(|req| {
            let uri = req.uri().to_string();
            async move {
                if uri.starts_with("https://lrclib.net/api/get?") {
                    Ok(http_client::Response::builder()
                        .status(200)
                        .body(http_client::AsyncBody::from(
                            r#"{"instrumental":false,"plainLyrics":"纯文本第一句\n纯文本第二句"}"#,
                        ))
                        .unwrap())
                } else {
                    Ok(http_client::Response::builder()
                        .status(200)
                        .body(http_client::AsyncBody::from(
                            r#"[
                                {"trackName":"Song (live)","artistName":"Artist","duration":200.0,"syncedLyrics":"[00:01.00]不同版本"},
                                {"trackName":"Song","artistName":"Artist","duration":208.0,"syncedLyrics":"[00:01.00]时长不符"},
                                {"trackName":"song","artistName":"Artist","duration":201.0,"syncedLyrics":"[00:05.00]时间轴第一句"}
                            ]"#,
                        ))
                        .unwrap())
                }
            }
        });
        assert_eq!(
            fetch_lrclib_lyrics(fake_upgrade, "Song", "Artist", Some(200.0)).await,
            Some(LyricsData::Synced(vec![LyricLine {
                time_ms: 5_000,
                text: Arc::from("时间轴第一句"),
            }]))
        );
    }
}
