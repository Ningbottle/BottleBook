use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, IntoElement,
    StatefulInteractiveElement as _, div, ease_out_quint, prelude::*, px,
};
use theme::ActiveTheme as _;
use ui::{
    Button, ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, Icon, IconButton,
    IconName, IconSize, LabelSize, TintColor, Tooltip, h_flex, v_flex,
};

use super::AppleMusicView;
use super::state::{PlaybackStatus, SCRIPT_FIELD_SEPARATOR, clamp_metadata, format_duration};

pub(crate) const MAX_PLAYLIST_TRACKS: usize = 40;
pub(crate) const MAX_USER_PLAYLISTS: usize = 24;
pub(crate) const SECTION_SEPARATOR: char = '\x1d';
pub(crate) const ROW_SEPARATOR: char = '\x1e';

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlaylistTrack {
    pub index: usize,
    pub persistent_id: String,
    pub name: String,
    pub artist: String,
    pub duration_secs: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UserPlaylist {
    pub persistent_id: String,
    pub name: String,
    pub track_count: usize,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct PlaylistSnapshot {
    pub current_name: String,
    pub current_track_pid: String,
    pub tracks: Vec<PlaylistTrack>,
    pub playlists: Vec<UserPlaylist>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlayTarget {
    CurrentPlaylistTrack { index: usize, persistent_id: String },
    UserPlaylist { persistent_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum PlaylistTab {
    #[default]
    Queue,
    Playlists,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) enum PlaylistState {
    #[default]
    Idle,
    Loading,
    Ready(PlaylistSnapshot),
}

#[cfg(test)]
impl PlaylistState {
    pub(crate) fn retained_bytes(&self) -> usize {
        match self {
            Self::Idle | Self::Loading => 0,
            Self::Ready(snap) => {
                snap.current_name.capacity()
                    + snap.current_track_pid.capacity()
                    + snap.tracks.capacity() * std::mem::size_of::<PlaylistTrack>()
                    + snap
                        .tracks
                        .iter()
                        .map(|t| t.persistent_id.capacity() + t.name.capacity() + t.artist.capacity())
                        .sum::<usize>()
                    + snap.playlists.capacity() * std::mem::size_of::<UserPlaylist>()
                    + snap
                        .playlists
                        .iter()
                        .map(|p| p.persistent_id.capacity() + p.name.capacity())
                        .sum::<usize>()
            }
        }
    }
}

pub(crate) fn parse_applescript_playlists(stdout: &str) -> PlaylistSnapshot {
    let trimmed = stdout.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() || trimmed == "not_running" {
        return PlaylistSnapshot::default();
    }
    let mut sections = trimmed.split(SECTION_SEPARATOR);
    let header_sec = sections.next().unwrap_or_default();
    let tracks_sec = sections.next().unwrap_or_default();
    let playlists_sec = sections.next().unwrap_or_default();

    let mut header_parts = header_sec.split(SCRIPT_FIELD_SEPARATOR);
    let current_name = header_parts.next().map(clamp_metadata).unwrap_or_default();
    let current_track_pid = header_parts.next().map(clamp_metadata).unwrap_or_default();

    let tracks = tracks_sec
        .split(ROW_SEPARATOR)
        .filter(|row| !row.trim().is_empty())
        .take(MAX_PLAYLIST_TRACKS)
        .filter_map(parse_track_row)
        .collect();

    let playlists = playlists_sec
        .split(ROW_SEPARATOR)
        .filter(|row| !row.trim().is_empty())
        .take(MAX_USER_PLAYLISTS)
        .filter_map(parse_playlist_row)
        .collect();

    PlaylistSnapshot {
        current_name,
        current_track_pid,
        tracks,
        playlists,
    }
}

fn parse_track_row(row: &str) -> Option<PlaylistTrack> {
    let mut parts = row.split(SCRIPT_FIELD_SEPARATOR);
    let index = parts.next()?.trim().parse::<usize>().ok()?.max(1);
    let persistent_id = clamp_metadata(parts.next()?);
    let name = clamp_metadata(parts.next()?);
    if name.is_empty() {
        return None;
    }
    let artist = parts.next().map(clamp_metadata).unwrap_or_default();
    let duration_secs = parts
        .next()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0);
    Some(PlaylistTrack {
        index,
        persistent_id,
        name,
        artist,
        duration_secs,
    })
}

fn parse_playlist_row(row: &str) -> Option<UserPlaylist> {
    let mut parts = row.split(SCRIPT_FIELD_SEPARATOR);
    let persistent_id = clamp_metadata(parts.next()?);
    let name = clamp_metadata(parts.next()?);
    if persistent_id.is_empty() || name.is_empty() {
        return None;
    }
    let track_count = parts
        .next()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    Some(UserPlaylist {
        persistent_id,
        name,
        track_count,
    })
}

impl AppleMusicView {
    pub(super) fn render_playlist_drawer(&self, cx: &Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let active_tab = self.playlist_tab;

        let tab_bar = h_flex()
            .flex_shrink_0()
            .px(px(10.))
            .py(px(4.))
            .border_b_1()
            .border_color(colors.border_variant.alpha(0.7))
            .items_center()
            .justify_between()
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("apple-music-tab-queue", "当前列表")
                            .size(ButtonSize::Compact)
                            .label_size(LabelSize::Small)
                            .style(if active_tab == PlaylistTab::Queue {
                                ButtonStyle::Tinted(TintColor::Accent)
                            } else {
                                ButtonStyle::Subtle
                            })
                            .on_click(cx.listener(|music, _, _, cx| {
                                music.set_playlist_tab(PlaylistTab::Queue, cx);
                            })),
                    )
                    .child(
                        Button::new("apple-music-tab-playlists", "全部歌单")
                            .size(ButtonSize::Compact)
                            .label_size(LabelSize::Small)
                            .style(if active_tab == PlaylistTab::Playlists {
                                ButtonStyle::Tinted(TintColor::Accent)
                            } else {
                                ButtonStyle::Subtle
                            })
                            .on_click(cx.listener(|music, _, _, cx| {
                                music.set_playlist_tab(PlaylistTab::Playlists, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .items_center()
                    .child(
                        IconButton::new("apple-music-playlist-refresh", IconName::RefreshTitle)
                            .size(ButtonSize::Compact)
                            .icon_size(IconSize::XSmall)
                            .style(ButtonStyle::Subtle)
                            .tooltip(Tooltip::text("刷新播放列表"))
                            .on_click(cx.listener(|music, _, _, cx| {
                                music.refresh_playlists(cx);
                            })),
                    )
                    .child(
                        IconButton::new("apple-music-playlist-close", IconName::ChevronDown)
                            .size(ButtonSize::Compact)
                            .icon_size(IconSize::XSmall)
                            .style(ButtonStyle::Subtle)
                            .tooltip(Tooltip::text("收起播放列表"))
                            .on_click(cx.listener(|music, _, _, cx| {
                                music.toggle_playlist(cx);
                            })),
                    ),
            );

        let body: AnyElement = if self.snapshot.status == PlaybackStatus::NotRunning {
            empty_playlist_caption("Apple Music 未启动，点击下方播放即可打开", colors.text_muted)
        } else {
            match &self.playlist_state {
                PlaylistState::Idle | PlaylistState::Loading => {
                    empty_playlist_caption("正在读取播放列表…", colors.text_muted)
                }
                PlaylistState::Ready(data) => match active_tab {
                    PlaylistTab::Queue => self.render_queue_rows(data, cx),
                    PlaylistTab::Playlists => self.render_user_playlist_rows(data, cx),
                },
            }
        };

        v_flex()
            .id("apple-music-playlist-drawer")
            .debug_selector(|| "apple-music-playlist-drawer".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(tab_bar)
            .child(body)
            .with_animation(
                ("apple-music-playlist-appear", active_tab as usize),
                Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(0.45 + 0.55 * delta),
            )
            .into_any_element()
    }

    fn render_queue_rows(&self, data: &PlaylistSnapshot, cx: &Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        if data.tracks.is_empty() {
            return empty_playlist_caption("当前队列暂无曲目，可切换到“全部歌单”选播", colors.text_muted);
        }
        let hover_bg = colors.ghost_element_hover;
        let current_title = self
            .snapshot
            .track
            .as_ref()
            .map(|t| (t.name.as_str(), t.artist.as_str()));

        v_flex()
            .id("apple-music-queue-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(8.))
            .py(px(4.))
            .gap(px(2.))
            .overflow_y_scroll()
            .children(data.tracks.iter().enumerate().map(|(row_ix, item)| {
                let is_current = (!data.current_track_pid.is_empty()
                    && item.persistent_id == data.current_track_pid)
                    || current_title == Some((item.name.as_str(), item.artist.as_str()));
                let target = PlayTarget::CurrentPlaylistTrack {
                    index: item.index,
                    persistent_id: item.persistent_id.clone(),
                };
                let dur_text = item.duration_secs.and_then(format_duration);
                h_flex()
                    .id(("apple-music-queue-row", row_ix))
                    .w_full()
                    .px(px(6.))
                    .py(px(4.))
                    .gap(px(6.))
                    .rounded_md()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(is_current, |row| row.bg(colors.ghost_element_selected))
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(cx.listener(move |music, _, _, cx| {
                        music.dispatch_play_target(target.clone(), cx);
                    }))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                div()
                                    .size(px(5.))
                                    .rounded_full()
                                    .flex_none()
                                    .bg(if is_current {
                                        colors.text_accent
                                    } else {
                                        gpui::transparent_black()
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .font_weight(if is_current {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_current {
                                        colors.text_accent
                                    } else {
                                        colors.text
                                    })
                                    .truncate()
                                    .child(if item.artist.is_empty() {
                                        item.name.clone()
                                    } else {
                                        format!("{} · {}", item.name, item.artist)
                                    }),
                            ),
                    )
                    .when_some(dur_text, |row, dur| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(colors.text_placeholder)
                                .child(dur),
                        )
                    })
            }))
            .into_any_element()
    }

    fn render_user_playlist_rows(
        &self,
        data: &PlaylistSnapshot,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        if data.playlists.is_empty() {
            return empty_playlist_caption("尚未创建本地歌单", colors.text_muted);
        }
        let hover_bg = colors.ghost_element_hover;

        v_flex()
            .id("apple-music-user-playlists")
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(8.))
            .py(px(4.))
            .gap(px(2.))
            .overflow_y_scroll()
            .children(data.playlists.iter().enumerate().map(|(row_ix, pl)| {
                let is_current = !data.current_name.is_empty() && pl.name == data.current_name;
                let target = PlayTarget::UserPlaylist {
                    persistent_id: pl.persistent_id.clone(),
                };
                h_flex()
                    .id(("apple-music-playlist-row", row_ix))
                    .w_full()
                    .px(px(6.))
                    .py(px(4.))
                    .gap(px(6.))
                    .rounded_md()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(is_current, |row| row.bg(colors.ghost_element_selected))
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(cx.listener(move |music, _, _, cx| {
                        music.dispatch_play_target(target.clone(), cx);
                    }))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                Icon::new(IconName::MusicNote)
                                    .size(IconSize::XSmall)
                                    .color(if is_current { Color::Accent } else { Color::Muted }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(if is_current {
                                        colors.text_accent
                                    } else {
                                        colors.text
                                    })
                                    .truncate()
                                    .child(pl.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(colors.text_placeholder)
                            .child(format!("{} 首", pl.track_count)),
                    )
            }))
            .into_any_element()
    }
}

fn empty_playlist_caption(text: &'static str, color: gpui::Hsla) -> AnyElement {
    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .px_3()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_center()
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(color)
                .child(text),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_playlists_and_queue_tracks_cleanly() {
        let raw = concat!(
            "我的最爱\x1fTRK02\x1d",
            "1\x1fTRK01\x1f晴天\x1f周杰伦\x1f269.0\x1e",
            "2\x1fTRK02\x1f七里香\x1f周杰伦\x1f299.5\x1d",
            "PL01\x1f我的最爱\x1f18\x1e",
            "PL02\x1f轻音乐专注\x1f42\n"
        );
        let snap = parse_applescript_playlists(raw);
        assert_eq!(snap.current_name, "我的最爱");
        assert_eq!(snap.current_track_pid, "TRK02");
        assert_eq!(snap.tracks.len(), 2);
        assert_eq!(snap.tracks[0].name, "晴天");
        assert_eq!(snap.tracks[1].duration_secs, Some(299.5));
        assert_eq!(snap.playlists.len(), 2);
        assert_eq!(snap.playlists[1].name, "轻音乐专注");
        assert_eq!(snap.playlists[1].track_count, 42);
    }
}
