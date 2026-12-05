use collections::HashSet;
use editor::{Editor, SelectionEffects, scroll::Autoscroll};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, EntityId, Focusable as _, MouseButton, Pixels,
    SharedString, WeakEntity, canvas, div, fill, point, prelude::*, px, size,
};
use language::BufferVersion;
use theme::ActiveTheme as _;
use ui::{
    ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, FixedWidth as _, IconButton,
    IconName, IconSize, Label, LabelCommon as _, Tooltip, h_flex, v_flex,
};

use super::MarkdownNotesPanel;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OutlineItem {
    pub level: u8,
    pub depth: u8,
    pub title: SharedString,
    pub row: u32,
    pub has_children: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VisibleOutlineItem<'a> {
    pub item: &'a OutlineItem,
    pub is_active: bool,
    pub is_collapsed: bool,
}

#[derive(Default)]
pub(super) struct OutlineState {
    cached_buffer_id: Option<EntityId>,
    cached_version: Option<BufferVersion>,
    items: Vec<OutlineItem>,
    collapsed_rows: HashSet<u32>,
    active_row: Option<u32>,
}

impl OutlineState {
    pub(super) fn sync_from_editor(
        &mut self,
        editor: Option<&Entity<Editor>>,
        cx: &mut App,
    ) -> bool {
        let Some(editor_entity) = editor else {
            return self.clear();
        };
        let Some(buffer) = editor_entity.read(cx).buffer().read(cx).as_singleton() else {
            return self.clear();
        };
        let buffer_id = buffer.entity_id();
        let mut changed = self.cached_buffer_id != Some(buffer_id);
        if changed {
            self.collapsed_rows.clear();
            self.cached_buffer_id = Some(buffer_id);
            self.cached_version = None;
        }
        let version = buffer.read(cx).version();
        if self.cached_version.as_ref() != Some(&version) {
            let parsed = editor_entity.update(cx, |editor, cx| editor.markdown_headings(cx));
            let items = parsed
                .as_ref()
                .map(|(_, _, headings)| build_outline_items(headings))
                .unwrap_or_default();
            if self.items != items {
                changed = true;
                self.items = items;
                self.collapsed_rows.retain(|row| {
                    self.items
                        .iter()
                        .any(|item| item.row == *row && item.has_children)
                });
            }
            self.cached_version = parsed.map(|(_, version, _)| version);
        }
        let cursor_row = editor_entity.update(cx, |editor, cx| {
            let snapshot = editor.display_snapshot(cx);
            editor
                .selections
                .newest::<language::Point>(&snapshot)
                .head()
                .row
        });
        let active_row = active_heading_row(&self.items, cursor_row);
        changed |= self.active_row != active_row;
        self.active_row = active_row;
        changed
    }

    fn clear(&mut self) -> bool {
        let changed = self.cached_buffer_id.is_some();

        self.cached_buffer_id = None;
        self.cached_version = None;
        self.items.clear();
        self.collapsed_rows.clear();
        self.active_row = None;
        changed
    }

    pub(super) fn toggle_collapse(&mut self, row: u32) {
        if !self.collapsed_rows.remove(&row) {
            self.collapsed_rows.insert(row);
        }
    }

    pub(super) fn toggle_collapse_all(&mut self) {
        let parents: Vec<u32> = self
            .items
            .iter()
            .filter(|item| item.has_children)
            .map(|item| item.row)
            .collect();
        if parents.is_empty() {
            return;
        }
        if self.all_collapsed() {
            self.collapsed_rows.clear();
        } else {
            self.collapsed_rows.extend(parents);
        }
    }

    pub(super) fn all_collapsed(&self) -> bool {
        let mut has_parent = false;
        for item in &self.items {
            if item.has_children {
                has_parent = true;
                if !self.collapsed_rows.contains(&item.row) {
                    return false;
                }
            }
        }
        has_parent
    }

    pub(super) fn visible_items(&self) -> Vec<VisibleOutlineItem<'_>> {
        let mut visible = Vec::with_capacity(self.items.len());
        let mut collapsed_depth: Option<u8> = None;

        for item in &self.items {
            if let Some(limit) = collapsed_depth {
                if item.depth > limit {
                    continue;
                }
                collapsed_depth = None;
            }
            let is_collapsed = item.has_children && self.collapsed_rows.contains(&item.row);
            if is_collapsed {
                collapsed_depth = Some(item.depth);
            }
            let is_active = self.active_row == Some(item.row);
            visible.push(VisibleOutlineItem {
                item,
                is_active,
                is_collapsed,
            });
        }
        visible
    }

    pub(super) fn render(
        &self,
        active_editor: Option<WeakEntity<Editor>>,
        cx: &Context<MarkdownNotesPanel>,
    ) -> AnyElement {
        if self.items.is_empty() {
            return v_flex()
                .child(Label::new("当前笔记暂无标题").color(Color::Muted))
                .into_any_element();
        }
        let visible = self.visible_items();
        let all_collapsed = self.all_collapsed();
        let mut list = v_flex().when(self.items.iter().any(|item| item.has_children), |list| {
            let label = if all_collapsed {
                "全部展开"
            } else {
                "全部折叠"
            };
            list.child(
                h_flex().justify_end().child(
                    IconButton::new(
                        "outline-collapse-all",
                        if all_collapsed {
                            IconName::ChevronUpDown
                        } else {
                            IconName::ListCollapse
                        },
                    )
                    .size(ButtonSize::Compact)
                    .style(ButtonStyle::Subtle)
                    .aria_label(label)
                    .tooltip(Tooltip::text(label))
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.outline.toggle_collapse_all();
                        cx.notify();
                    })),
                ),
            )
        });
        for (index, entry) in visible.iter().enumerate() {
            let next_depth = visible.get(index + 1).map_or(0, |next| next.item.depth);
            list = list.child(render_outline_row(
                entry,
                next_depth,
                active_editor.clone(),
                cx,
            ));
        }
        list.into_any_element()
    }
}

fn render_outline_row(
    entry: &VisibleOutlineItem<'_>,
    next_depth: u8,
    editor_weak: Option<WeakEntity<Editor>>,
    cx: &Context<MarkdownNotesPanel>,
) -> AnyElement {
    let colors = cx.theme().colors();
    let item = entry.item;
    let row = item.row;

    let leading: AnyElement = if item.has_children {
        let icon = if entry.is_collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        div()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                IconButton::new(("outline-toggle", row as usize), icon)
                    .size(ButtonSize::Compact)
                    .width(px(16.))
                    .icon_size(IconSize::XSmall)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text(if entry.is_collapsed {
                        "展开子标题"
                    } else {
                        "折叠子标题"
                    }))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.outline.toggle_collapse(row);
                        cx.notify();
                    })),
            )
            .into_any_element()
    } else {
        div().w(px(16.)).flex_shrink_0().into_any_element()
    };

    let indent = OUTLINE_INDENT * f32::from(item.depth);
    let is_active = entry.is_active;
    let depth = item.depth;
    let guide_color = colors.text_muted.opacity(0.45);

    div()
        .id(("outline-heading", row as usize))
        .relative()
        .w_full()
        .pl(indent)
        .pr_1p5()
        .py_0p5()
        .cursor_pointer()
        .when(is_active, |el| el.bg(colors.ghost_element_hover))
        .hover(move |style| style.bg(colors.ghost_element_hover))
        .when(depth > 0, |el| {
            el.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        for level in 0..depth {
                            let x = bounds.left() + px(7.) + OUTLINE_INDENT * f32::from(level);
                            let bottom = if level < next_depth {
                                bounds.bottom()
                            } else {
                                bounds.center().y
                            };
                            let mut y = bounds.top();
                            while y < bottom {
                                let height = px(2.).min(bottom - y);
                                window.paint_quad(fill(
                                    Bounds {
                                        origin: point(x, y),
                                        size: size(px(1.), height),
                                    },
                                    guide_color,
                                ));
                                y += px(4.);
                            }
                            if level + 1 == depth {
                                for offset in [0., 4.] {
                                    window.paint_quad(fill(
                                        Bounds {
                                            origin: point(x + px(offset), bounds.center().y),
                                            size: size(px(2.), px(1.)),
                                        },
                                        guide_color,
                                    ));
                                }
                            }
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
        })
        .child(
            h_flex()
                .min_w_0()
                .items_center()
                .gap_1()
                .child(leading)
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(item.title.clone())
                            .color(if is_active {
                                Color::Default
                            } else {
                                Color::Muted
                            })
                            .line_clamp(2),
                    ),
                ),
        )
        .on_click(move |_, window, cx| {
            if let Some(editor) = editor_weak.as_ref().and_then(|weak| weak.upgrade()) {
                editor.update(cx, |editor, cx| {
                    let point = language::Point::new(row, 0);
                    editor.change_selections(
                        SelectionEffects::scroll(Autoscroll::center()),
                        window,
                        cx,
                        |s| s.select_ranges([point..point]),
                    );
                });
                window.focus(&editor.focus_handle(cx), cx);
            }
        })
        .into_any_element()
}

const OUTLINE_INDENT: Pixels = px(13.);

pub(super) fn build_outline_items(raw: &[MarkdownHeading]) -> Vec<OutlineItem> {
    let mut ancestors = Vec::new();
    raw.iter()
        .enumerate()
        .map(|(index, heading)| {
            while ancestors
                .last()
                .is_some_and(|level| *level >= heading.level)
            {
                ancestors.pop();
            }
            let depth = ancestors.len() as u8;
            ancestors.push(heading.level);
            OutlineItem {
                level: heading.level,
                depth,
                title: SharedString::from(heading.title.clone()),
                row: heading.row,
                has_children: raw
                    .get(index + 1)
                    .is_some_and(|next| next.level > heading.level),
            }
        })
        .collect()
}

pub(super) fn active_heading_row(items: &[OutlineItem], cursor_row: u32) -> Option<u32> {
    let idx = items.partition_point(|item| item.row <= cursor_row);
    idx.checked_sub(1).map(|i| items[i].row)
}

pub(super) type MarkdownHeading = editor::EditorMarkdownHeading;

#[cfg(test)]
pub(super) fn extract_markdown_headings<'a>(
    chunks: impl Iterator<Item = &'a str>,
) -> Vec<MarkdownHeading> {
    let mut source = String::new();
    for chunk in chunks {
        source.push_str(chunk);
    }
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(ix, _)| ix + 1))
        .collect();
    editor::extract_markdown_headings_with_parser(&source, |offset| {
        line_starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1) as u32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nests_skipped_heading_levels_under_existing_parents() {
        let raw = vec![
            MarkdownHeading {
                level: 2,
                title: "节一".into(),
                row: 0,
            },
            MarkdownHeading {
                level: 3,
                title: "小节".into(),
                row: 4,
            },
            MarkdownHeading {
                level: 5,
                title: "细目".into(),
                row: 8,
            },
            MarkdownHeading {
                level: 2,
                title: "节二".into(),
                row: 12,
            },
        ];
        let items = build_outline_items(&raw);
        assert_eq!(items[0].depth, 0);
        assert!(items[0].has_children);
        assert_eq!(items[1].depth, 1);
        assert!(items[1].has_children);
        assert_eq!(items[2].depth, 2);
        assert!(!items[2].has_children);
        assert_eq!(items[3].depth, 0);
        assert!(!items[3].has_children);
    }

    #[test]
    fn collapse_and_active_heading_track_cursor_row() {
        let raw = vec![
            MarkdownHeading {
                level: 1,
                title: "章一".into(),
                row: 1,
            },
            MarkdownHeading {
                level: 2,
                title: "节一".into(),
                row: 5,
            },
            MarkdownHeading {
                level: 3,
                title: "子节".into(),
                row: 9,
            },
            MarkdownHeading {
                level: 1,
                title: "章二".into(),
                row: 15,
            },
        ];
        let mut state = OutlineState {
            items: build_outline_items(&raw),
            ..Default::default()
        };
        assert_eq!(active_heading_row(&state.items, 0), None);
        assert_eq!(active_heading_row(&state.items, 7), Some(5));
        assert_eq!(active_heading_row(&state.items, 15), Some(15));

        state.active_row = Some(9);
        state.toggle_collapse(1);
        let visible_titles: Vec<&str> = state
            .visible_items()
            .into_iter()
            .map(|entry| entry.item.title.as_ref())
            .collect();
        assert_eq!(visible_titles, vec!["章一", "章二"]);

        state.toggle_collapse_all();
        assert!(state.all_collapsed());
        assert_eq!(state.visible_items().len(), 2);

        state.toggle_collapse_all();
        assert!(!state.all_collapsed());
        assert_eq!(state.visible_items().len(), 4);
    }

    #[test]
    fn extract_headings_skips_frontmatter_and_code_blocks_and_parses_setext() {
        let doc = "---\ntitle: Test\n# not heading\n---\n\n# Title One\n\n```md\n## Inside Code\n```\n\n### Subheading ##\n\nSetext One\n===\n\nSetext Two\n---\n";
        let chunks = [&doc[..15], &doc[15..42], &doc[42..]];
        let headings = extract_markdown_headings(chunks.into_iter());
        assert_eq!(
            headings,
            vec![
                MarkdownHeading {
                    level: 1,
                    title: "Title One".to_string(),
                    row: 5,
                },
                MarkdownHeading {
                    level: 3,
                    title: "Subheading".to_string(),
                    row: 11,
                },
                MarkdownHeading {
                    level: 1,
                    title: "Setext One".to_string(),
                    row: 13,
                },
                MarkdownHeading {
                    level: 2,
                    title: "Setext Two".to_string(),
                    row: 16,
                },
            ]
        );
    }
}
