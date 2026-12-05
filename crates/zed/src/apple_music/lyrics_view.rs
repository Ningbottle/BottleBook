use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, IntoElement, Pixels,
    StatefulInteractiveElement as _, div, ease_out_quint, prelude::*, px,
};
use theme::ActiveTheme as _;
use ui::{Tooltip, v_flex};

use super::AppleMusicView;
use super::lyrics::{LyricLine, LyricsData, LyricsState};

impl AppleMusicView {
    pub(super) fn render_lyrics_stage(
        &self,
        effective_height: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let body: AnyElement = match &self.lyrics_state {
            LyricsState::Loading => status_caption("正在匹配时间轴歌词…", colors.text_muted),
            LyricsState::Ready(LyricsData::Instrumental) => {
                status_caption("♪ 纯音乐 · 无歌词", colors.text_muted)
            }
            LyricsState::Ready(LyricsData::Synced(lines)) if !lines.is_empty() => {
                self.render_synced_lines(lines, effective_height, cx)
            }
            LyricsState::Ready(LyricsData::Plain(lines)) if !lines.is_empty() => v_flex()
                .id("apple-music-plain-lyrics")
                .flex_1()
                .min_h_0()
                .w_full()
                .px_2()
                .gap(px(4.))
                .items_center()
                .overflow_y_scroll()
                .children(lines.iter().map(|line| {
                    div()
                        .max_w_full()
                        .text_center()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(colors.text_muted)
                        .truncate()
                        .child(line.to_string())
                }))
                .into_any_element(),
            _ => status_caption("暂无匹配歌词", colors.text_placeholder),
        };

        let stage_variant = match &self.lyrics_state {
            LyricsState::Idle => 0,
            LyricsState::Loading => 1,
            LyricsState::Ready(_) => 2,
            LyricsState::Unavailable => 3,
        };
        let stage_key = (self.lyrics_generation as usize)
            .wrapping_mul(8)
            .wrapping_add(stage_variant);

        v_flex()
            .id("apple-music-lyrics")
            .debug_selector(|| "apple-music-lyrics".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .mt(px(4.))
            .pt(px(6.))
            .border_t_1()
            .border_color(colors.border_variant.alpha(0.6))
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(body)
            .with_animation(
                ("apple-music-lyrics-stage", stage_key),
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(0.45 + 0.55 * delta),
            )
            .into_any_element()
    }

    fn render_synced_lines(
        &self,
        lines: &[LyricLine],
        effective_height: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let hover_bg = colors.ghost_element_hover;
        let window_size = if effective_height >= px(420.) {
            7
        } else if effective_height >= px(330.) {
            5
        } else {
            3
        };
        let active = self.active_lyric_index;
        let active_time_ms = active.and_then(|idx| lines.get(idx)).map(|line| line.time_ms);
        let anchor = active.unwrap_or(0);
        let half = window_size / 2;
        let total = lines.len();
        let start = if total <= window_size {
            0
        } else {
            anchor
                .saturating_sub(half)
                .min(total.saturating_sub(window_size))
        };
        let end = (start + window_size).min(total);

        v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .px_1()
            .gap(px(3.))
            .items_center()
            .justify_center()
            .overflow_hidden()
            .children((start..end).map(|idx| {
                let line = &lines[idx];
                let is_active = active_time_ms == Some(line.time_ms);
                let distance = idx.abs_diff(anchor);
                let muted_alpha = if active.is_none() && idx == 0 {
                    0.85
                } else if distance <= 1 {
                    0.72
                } else {
                    0.44
                };
                let time_ms = line.time_ms;
                let row = div()
                    .id(("apple-music-lyric-line", idx))
                    .w_full()
                    .px_2()
                    .py(px(1.5))
                    .rounded_md()
                    .cursor_pointer()
                    .text_center()
                    .truncate()
                    .hover(move |style| style.bg(hover_bg))
                    .tooltip(Tooltip::text("点击跳到此句播放"))
                    .on_click(cx.listener(move |music, _, _, cx| {
                        music.seek_to_ms(time_ms, cx);
                    }))
                    .map(|row| {
                        if is_active {
                            row.text_size(px(13.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colors.text)
                        } else {
                            row.text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(colors.text_muted.alpha(muted_alpha))
                        }
                    })
                    .child(line.text.to_string());

                if is_active {
                    row.with_animation(
                        ("apple-music-lyric-active", idx),
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                        |el, delta| el.opacity(0.55 + 0.45 * delta),
                    )
                    .into_any_element()
                } else {
                    row.into_any_element()
                }
            }))
            .into_any_element()
    }
}

fn status_caption(text: &'static str, color: gpui::Hsla) -> AnyElement {
    div()
        .px_2()
        .text_center()
        .text_size(px(11.5))
        .line_height(px(16.))
        .text_color(color)
        .child(text)
        .into_any_element()
}
