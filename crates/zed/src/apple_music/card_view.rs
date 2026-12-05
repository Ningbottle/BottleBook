use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, EntityId, FontWeight, ImageSource,
    IntoElement, ObjectFit, Pixels, Role, StatefulInteractiveElement, div, ease_out_quint, img,
    prelude::*, px, relative,
};
use theme::ActiveTheme as _;
use ui::{
    ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, Icon, IconButton, IconName,
    IconSize, Label, LabelCommon as _, LabelSize, Toggleable as _, Tooltip, h_flex,
    right_click_menu, v_flex,
};
use workspace::DraggedDockAccessory;

use super::AppleMusicView;
use super::config::LYRICS_HEIGHT_THRESHOLD;
use super::state::{MusicCommand, PlaybackStatus};

const COMPACT_HEIGHT_THRESHOLD: Pixels = px(176.);
const TALL_HEIGHT_THRESHOLD: Pixels = px(244.);
pub(super) const EXPANDED_LYRICS_HEIGHT: Pixels = px(348.);
const PRIVACY_AUTOMATION_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation";

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardLayoutMode {
    Compact,
    Standard,
    Tall,
}

#[derive(Clone, Copy)]
struct MusicCardScale {
    mode: CardLayoutMode,
    show_lyrics: bool,
    outer_py: Pixels,
    header_height: Pixels,
    cover_size: Pixels,
    cover_radius: Pixels,
    title_size: Pixels,
    title_lh: Pixels,
    controls_py: Pixels,
}

impl MusicCardScale {
    fn for_height(effective_height: Pixels, is_horizontal: bool, can_show_lyrics: bool) -> Self {
        let show_lyrics = can_show_lyrics && effective_height >= LYRICS_HEIGHT_THRESHOLD;
        if (!is_horizontal && effective_height >= TALL_HEIGHT_THRESHOLD) || show_lyrics {
            let cover_size = if is_horizontal {
                px(68.)
            } else if show_lyrics {
                ((effective_height - px(216.)) * 0.55 + px(72.)).clamp(px(80.), px(136.))
            } else {
                (effective_height - px(142.)).clamp(px(76.), px(172.))
            };
            let is_large = effective_height >= px(300.);
            Self {
                mode: CardLayoutMode::Tall,
                show_lyrics,
                outer_py: px(6.),
                header_height: px(26.),
                cover_size,
                cover_radius: px(12.),
                title_size: if is_large { px(15.) } else { px(14.) },
                title_lh: if is_large { px(20.) } else { px(19.) },
                controls_py: px(7.),
            }
        } else if effective_height >= COMPACT_HEIGHT_THRESHOLD {
            let cover_size = (effective_height - px(142.)).clamp(px(62.), px(82.));
            Self {
                mode: CardLayoutMode::Standard,
                show_lyrics: false,
                outer_py: px(6.),
                header_height: px(26.),
                cover_size,
                cover_radius: px(10.),
                title_size: px(14.),
                title_lh: px(18.),
                controls_py: px(6.),
            }
        } else {
            Self {
                mode: CardLayoutMode::Compact,
                show_lyrics: false,
                outer_py: px(3.),
                header_height: px(22.),
                cover_size: px(48.),
                cover_radius: px(8.),
                title_size: px(13.),
                title_lh: px(17.),
                controls_py: px(4.),
            }
        }
    }
}

impl AppleMusicView {
    pub(super) fn card_view(
        &self,
        effective_height: Pixels,
        is_horizontal: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let can_show_lyrics = self.snapshot.status.is_active() && !self.is_playlist_open;
        let scale = MusicCardScale::for_height(effective_height, is_horizontal, can_show_lyrics);
        let is_playing = self.snapshot.status == PlaybackStatus::Playing;
        let card_border = if is_playing {
            colors.border_selected
        } else {
            colors.border_variant
        };
        let entity_id = cx.entity_id();

        let body = if self.is_playlist_open {
            self.playlist_body(effective_height, cx)
        } else {
            self.track_body(scale, effective_height, is_horizontal, cx)
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .px_3()
            .py(scale.outer_py)
            .child(
                drag_music_card(
                    v_flex()
                        .id("apple-music-card")
                        .debug_selector(|| "apple-music-card".into())
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .rounded(px(14.))
                        .bg(colors.elevated_surface_background)
                        .border_1()
                        .border_color(card_border)
                        .overflow_hidden()
                        .cursor_grab(),
                    entity_id,
                )
                .child(self.card_header(scale, cx))
                .child(body)
                .children(self.progress_bar_row(scale.show_lyrics, cx))
                .child(self.controls_strip(scale, effective_height, cx)),
            )
    }

    fn card_header(&self, scale: MusicCardScale, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let status = self.snapshot.status;
        let dot_color = match status {
            PlaybackStatus::Playing => colors.text_accent,
            PlaybackStatus::PermissionDenied => colors.icon_accent,
            _ => colors.text_muted.alpha(0.55),
        };
        let dot = div()
            .size(px(5.5))
            .rounded_full()
            .flex_none()
            .bg(dot_color)
            .with_animation(
                ("apple-music-status-dot", status as usize),
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(0.45 + 0.55 * delta),
            )
            .into_any_element();
        let view = cx.weak_entity();

        let header = h_flex()
            .id("apple-music-header")
            .debug_selector(|| "apple-music-drag".into())
            .flex_shrink_0()
            .h(scale.header_height)
            .pt(px(2.))
            .px(px(12.))
            .justify_between()
            .items_center()
            .child(
                h_flex()
                    .id("apple-music-header-title")
                    .min_w_0()
                    .flex_1()
                    .gap(px(6.))
                    .items_center()
                    .tooltip(Tooltip::text("拖动调整 Apple Music 位置"))
                    .child(dot)
                    .child(
                        Label::new(status.status_label())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
            )
            .child(self.placement_popover(cx));

        right_click_menu("apple-music-card-context")
            .maybe_menu(move |window, cx| {
                view.update(cx, |music, cx| music.placement_menu(window, cx))
                    .ok()
            })
            .trigger(move |_, _, _| header)
    }

    fn playlist_body(&self, effective_height: Pixels, cx: &Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let show_mini_now_playing =
            effective_height >= px(300.) && self.snapshot.status.is_active();
        let (title, secondary, _, _) = self.display_metadata();

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .when(show_mini_now_playing, |col| {
                col.child(
                    h_flex()
                        .flex_shrink_0()
                        .px(px(12.))
                        .py(px(4.))
                        .gap(px(8.))
                        .border_b_1()
                        .border_color(colors.border_variant.alpha(0.5))
                        .items_center()
                        .child(self.artwork_box(px(26.), px(6.), IconSize::XSmall, cx))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colors.text)
                                .truncate()
                                .child(format!("{title} · {secondary}")),
                        ),
                )
            })
            .child(self.render_playlist_drawer(cx))
            .into_any_element()
    }

    fn artwork_box(
        &self,
        size: Pixels,
        radius: Pixels,
        fallback_icon_size: IconSize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let artwork = self.artwork.clone();
        let art_gen = self.artwork_generation as usize;

        div()
            .id("apple-music-artwork")
            .debug_selector(|| "apple-music-artwork".into())
            .flex_none()
            .size(size)
            .rounded(radius)
            .overflow_hidden()
            .bg(colors.surface_background)
            .border_1()
            .border_color(colors.border_variant)
            .flex()
            .items_center()
            .justify_center()
            .map(|box_el| {
                if let Some(image) = artwork {
                    box_el.child(
                        img(ImageSource::Render(image))
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                            .rounded(radius)
                            .with_animation(
                                ("apple-music-art-fade", art_gen),
                                Animation::new(Duration::from_millis(180))
                                    .with_easing(ease_out_quint()),
                                |el, delta| el.opacity(0.4 + 0.6 * delta),
                            ),
                    )
                } else {
                    box_el.child(
                        Icon::new(IconName::MusicNote)
                            .size(fallback_icon_size)
                            .color(Color::Muted),
                    )
                }
            })
            .into_any_element()
    }

    fn track_body(
        &self,
        scale: MusicCardScale,
        effective_height: Pixels,
        is_horizontal: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let cover = self.artwork_box(
            scale.cover_size,
            scale.cover_radius,
            match scale.mode {
                CardLayoutMode::Tall if !is_horizontal => IconSize::XLarge,
                _ => IconSize::Medium,
            },
            cx,
        );

        let (title, secondary, tertiary, is_denied) = self.display_metadata();
        let subtitle_view = |text: String, centered: bool| -> AnyElement {
            if is_denied {
                div()
                    .id("apple-music-open-privacy")
                    .max_w_full()
                    .cursor_pointer()
                    .when(centered, |el| el.text_center())
                    .on_click(|_, _, cx| {
                        cx.open_url(PRIVACY_AUTOMATION_URL);
                    })
                    .child(
                        Label::new(text)
                            .size(LabelSize::Small)
                            .color(Color::Accent)
                            .truncate(),
                    )
                    .into_any_element()
            } else {
                div()
                    .max_w_full()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(colors.text_muted)
                    .when(centered, |el| el.text_center())
                    .truncate()
                    .child(text)
                    .into_any_element()
            }
        };

        if scale.mode == CardLayoutMode::Tall && !is_horizontal {
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(px(14.))
                .py(px(4.))
                .gap(if scale.show_lyrics { px(5.) } else { px(8.) })
                .items_center()
                .when(!scale.show_lyrics, |col| col.justify_center())
                .child(cover)
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(1.5))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_center()
                                .text_size(scale.title_size)
                                .line_height(scale.title_lh)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colors.text)
                                .truncate()
                                .child(title),
                        )
                        .child(subtitle_view(
                            match tertiary {
                                Some(ref album) if !is_denied => format!("{secondary} · {album}"),
                                _ => secondary,
                            },
                            true,
                        )),
                )
                .when(scale.show_lyrics, |col| {
                    col.child(self.render_lyrics_stage(effective_height, cx))
                })
                .into_any_element();
        }

        let is_compact = scale.mode == CardLayoutMode::Compact;
        let info_col = v_flex()
            .flex_1()
            .min_w_0()
            .justify_center()
            .gap(if is_compact { px(2.) } else { px(3.) })
            .child(
                div()
                    .min_w_0()
                    .text_size(scale.title_size)
                    .line_height(scale.title_lh)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.text)
                    .truncate()
                    .child(title),
            )
            .child(subtitle_view(
                if is_compact {
                    match tertiary {
                        Some(ref album) if !is_denied => format!("{secondary} · {album}"),
                        _ => secondary,
                    }
                } else {
                    secondary
                },
                false,
            ))
            .when(!is_compact && !is_denied, |col| {
                col.when_some(tertiary, |col, album| {
                    col.child(
                        div()
                            .min_w_0()
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(colors.text_placeholder)
                            .truncate()
                            .child(album),
                    )
                })
            });

        let top_row = h_flex()
            .when(!scale.show_lyrics, |row| row.flex_1())
            .when(scale.show_lyrics, |row| row.flex_shrink_0())
            .min_h_0()
            .w_full()
            .px(if is_compact { px(12.) } else { px(14.) })
            .py(if is_compact { px(4.) } else { px(6.) })
            .gap(if is_compact { px(10.) } else { px(12.) })
            .items_center()
            .child(cover)
            .child(info_col);

        if scale.show_lyrics {
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(px(10.))
                .child(top_row)
                .child(self.render_lyrics_stage(effective_height, cx))
                .into_any_element()
        } else {
            top_row.into_any_element()
        }
    }

    fn display_metadata(&self) -> (String, String, Option<String>, bool) {
        match self.snapshot.status {
            PlaybackStatus::PermissionDenied => (
                "未授予“音乐”控制权限".to_owned(),
                "点击打开系统自动化设置".to_owned(),
                None,
                true,
            ),
            PlaybackStatus::Launching => (
                "Apple Music".to_owned(),
                "正在启动本地播放器…".to_owned(),
                None,
                false,
            ),
            PlaybackStatus::NotRunning => (
                "Apple Music".to_owned(),
                "点击播放启动本地音乐".to_owned(),
                None,
                false,
            ),
            PlaybackStatus::Stopped => (
                "未在播放曲目".to_owned(),
                "在 Apple Music 中选曲播放".to_owned(),
                None,
                false,
            ),
            PlaybackStatus::Playing | PlaybackStatus::Paused => {
                if let Some(track) = &self.snapshot.track {
                    let title = if track.name.trim().is_empty() {
                        "未知曲目".to_owned()
                    } else {
                        track.name.clone()
                    };
                    let artist = track.artist.trim();
                    let album = track.album.trim();
                    match (artist.is_empty(), album.is_empty()) {
                        (false, false) => (
                            title,
                            artist.to_owned(),
                            (album != artist).then(|| album.to_owned()),
                            false,
                        ),
                        (false, true) => (title, artist.to_owned(), None, false),
                        (true, false) => (title, album.to_owned(), None, false),
                        (true, true) => (title, "Apple Music".to_owned(), None, false),
                    }
                } else {
                    (
                        "正在连接曲目…".to_owned(),
                        "Apple Music".to_owned(),
                        None,
                        false,
                    )
                }
            }
        }
    }

    fn progress_bar_row(&self, show_lyrics: bool, cx: &Context<Self>) -> Option<AnyElement> {
        if !show_lyrics || !self.snapshot.status.is_active() {
            return None;
        }
        let duration_secs = self
            .snapshot
            .track
            .as_ref()
            .and_then(|t| t.duration_secs)
            .filter(|d| d.is_finite() && *d > 0.0)?;
        let elapsed = self.current_elapsed_secs(cx);
        let ratio = ((elapsed / duration_secs) as f32).clamp(0.0, 1.0);
        let colors = cx.theme().colors();

        Some(
            div()
                .flex_shrink_0()
                .mx(px(14.))
                .mb(px(2.))
                .h(px(2.5))
                .rounded_full()
                .bg(colors.border_variant.alpha(0.65))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(ratio))
                        .rounded_full()
                        .bg(colors.text_accent.alpha(0.85)),
                )
                .into_any_element(),
        )
    }

    fn controls_strip(
        &self,
        scale: MusicCardScale,
        effective_height: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let status = self.snapshot.status;
        let is_playing = status == PlaybackStatus::Playing;
        let is_compact = scale.mode == CardLayoutMode::Compact;
        let skip_disabled = !status.is_active() && status != PlaybackStatus::Stopped;
        let play_disabled = status == PlaybackStatus::Launching;
        let play_icon = if is_playing {
            IconName::DebugPause
        } else {
            IconName::PlayFilled
        };
        let play_tooltip = match status {
            PlaybackStatus::Playing => "暂停",
            PlaybackStatus::NotRunning => "启动 Apple Music 并播放",
            _ => "播放",
        };
        let play_diameter = if is_compact { px(30.) } else { px(34.) };
        let step_diameter = if is_compact { px(26.) } else { px(28.) };
        let play_bg = if is_playing {
            colors.text_accent.alpha(0.16)
        } else {
            colors.surface_background
        };
        let play_hover = if is_playing {
            colors.text_accent.alpha(0.24)
        } else {
            colors.element_hover
        };
        let play_border = if is_playing {
            colors.text_accent.alpha(0.45)
        } else {
            colors.border_variant
        };
        let step_hover = colors.ghost_element_hover;
        let step_active = colors.ghost_element_active;
        let is_lyrics_expanded = effective_height >= LYRICS_HEIGHT_THRESHOLD && !self.is_playlist_open;

        let left_slot: AnyElement = if status.is_active() {
            let lyric_tooltip = if is_lyrics_expanded {
                "收起歌词区域"
            } else {
                "展开歌词区域"
            };
            div()
                .id("apple-music-lyrics-toggle")
                .w(px(28.))
                .h(px(24.))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(is_lyrics_expanded, |el| el.bg(colors.ghost_element_selected))
                .hover(move |style| style.bg(step_hover))
                .tooltip(Tooltip::text(lyric_tooltip))
                .active(move |style| style.bg(step_active))
                .on_click(cx.listener(|music, _, _, cx| {
                    music.toggle_lyrics_expanded(cx);
                }))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if is_lyrics_expanded {
                            colors.text_accent
                        } else {
                            colors.text_muted
                        })
                        .child("词"),
                )
                .into_any_element()
        } else {
            div().w(px(28.)).into_any_element()
        };

        let prev_btn = transport_circle_button(
            "apple-music-prev",
            IconName::SkipBack,
            "上一首",
            step_diameter,
            skip_disabled,
            step_hover,
            step_active,
            cx,
            MusicCommand::PreviousTrack,
        );

        let play_btn = div()
            .id("apple-music-play-pause")
            .debug_selector(|| "apple-music-play-pause".into())
            .role(Role::Button)
            .aria_label(play_tooltip)
            .size(play_diameter)
            .rounded_full()
            .border_1()
            .border_color(play_border)
            .bg(play_bg)
            .flex()
            .items_center()
            .justify_center()
            .when(!play_disabled, |btn| {
                btn.cursor_pointer()
                    .hover(move |style| style.bg(play_hover))
                    .active(move |style| style.bg(step_active))
                    .tooltip(Tooltip::text(play_tooltip))
                    .on_click(cx.listener(|music, _, _, cx| {
                        music.dispatch_command(MusicCommand::PlayPause, cx);
                    }))
            })
            .when(play_disabled, |btn| btn.opacity(0.5))
            .child(
                Icon::new(play_icon)
                    .size(IconSize::Small)
                    .color(if is_playing {
                        Color::Accent
                    } else {
                        Color::Default
                    }),
            );

        let next_btn = transport_circle_button(
            "apple-music-next",
            IconName::SkipForward,
            "下一首",
            step_diameter,
            skip_disabled,
            step_hover,
            step_active,
            cx,
            MusicCommand::NextTrack,
        );

        let playlist_tooltip = if self.is_playlist_open {
            "收起播放列表"
        } else {
            "播放列表"
        };
        let playlist_btn = h_flex()
            .id("apple-music-playlist-slot")
            .debug_selector(|| "apple-music-playlist-btn".into())
            .w(px(28.))
            .justify_end()
            .child(
                IconButton::new("apple-music-playlist-btn", IconName::ListMusic)
                    .size(ButtonSize::Compact)
                    .icon_size(IconSize::Small)
                    .style(ButtonStyle::Subtle)
                    .toggle_state(self.is_playlist_open)
                    .selected_icon_color(Color::Accent)
                    .aria_label(playlist_tooltip)
                    .tooltip(Tooltip::text(playlist_tooltip))
                    .on_click(cx.listener(|music, _, _, cx| {
                        music.toggle_playlist(cx);
                    })),
            );

        h_flex()
            .flex_shrink_0()
            .mx(px(12.))
            .py(scale.controls_py)
            .border_t_1()
            .border_color(colors.border_variant)
            .items_center()
            .justify_between()
            .child(left_slot)
            .child(
                h_flex()
                    .items_center()
                    .justify_center()
                    .gap(if is_compact { px(8.) } else { px(12.) })
                    .child(prev_btn)
                    .child(play_btn)
                    .child(next_btn),
            )
            .child(playlist_btn)
    }
}

fn transport_circle_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    diameter: Pixels,
    disabled: bool,
    hover_bg: gpui::Hsla,
    active_bg: gpui::Hsla,
    cx: &Context<AppleMusicView>,
    command: MusicCommand,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .size(diameter)
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .when(!disabled, |btn| {
            btn.cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .active(move |style| style.bg(active_bg))
                .tooltip(Tooltip::text(label))
                .on_click(cx.listener(move |music, _, _, cx| {
                    music.dispatch_command(command, cx);
                }))
        })
        .when(disabled, |btn| btn.opacity(0.38))
        .child(Icon::new(icon).size(IconSize::Small).color(if disabled {
            Color::Muted
        } else {
            Color::Default
        }))
}

fn drag_music_card<E: StatefulInteractiveElement>(element: E, entity_id: EntityId) -> E {
    element
        .role(Role::Group)
        .on_drag(
            DraggedDockAccessory {
                entity_id,
                label: "Apple Music".into(),
            },
            |drag, _, _, cx| cx.new(|_| drag.clone()),
        )
}
