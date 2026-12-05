use std::{collections::HashSet, sync::Arc};

use editor::Editor;
use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, PathBuilder, Pixels, Point as GpuiPoint, Render, Role, Subscription, WeakEntity,
    Window, canvas, div, point, prelude::*, px, uniform_list,
};
use project::markdown_index::{
    MarkdownIndexEvent, MarkdownVaultIndex, VaultNoteKey, WikilinkResolution,
};
use theme::ActiveTheme as _;
use ui::{
    Button, ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, Disableable as _,
    FixedWidth as _, Icon, IconButton, IconName, IconSize, Label, LabelCommon as _, LabelSize,
    StyledExt as _, TintColor, Tooltip, h_flex, v_flex,
};
use util::ResultExt as _;
use workspace::{ModalView, Toast, Workspace, notifications::NotificationId};

use super::{OpenRelations, links_view::open_note_at_line, note_key_for_editor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinksViewMode {
    Booklet,
    StarChain,
}

const NODE_HEIGHT: Pixels = px(44.);
const VISIBLE_NODES: usize = 5;
const STAR_PAGE_CAPACITY: usize = 12;

pub(crate) fn open_relations(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let project = workspace.project().read(cx);
    let anchor = workspace
        .active_item(cx)
        .and_then(|item| item.downcast::<Editor>())
        .and_then(|editor| note_key_for_editor(editor.read(cx), project, cx));
    let Some(anchor) = anchor else {
        workspace.show_toast(
            Toast::new(
                NotificationId::unique::<OpenRelations>(),
                "打开已保存的笔记后可查看知识链",
            )
            .autohide(),
            cx,
        );
        return;
    };
    let index = project.markdown_index();
    let owner = cx.weak_entity();
    workspace.toggle_modal(window, cx, |_, cx| {
        NoteRelations::new(owner, index, anchor, cx)
    });
}

#[derive(Clone, Debug)]
struct StarRelationNode {
    key: VaultNoteKey,
    title: String,
    path: String,
    excerpt: Option<String>,
    line: Option<u32>,
    is_mutual: bool,
}

#[derive(Default)]
struct RelationGraph {
    incoming: Arc<[VaultNoteKey]>,
    outgoing: Arc<[VaultNoteKey]>,
    incoming_nodes: Vec<StarRelationNode>,
    outgoing_nodes: Vec<StarRelationNode>,
    unresolved: usize,
    ambiguous: usize,
}

impl RelationGraph {
    fn for_note(index: &MarkdownVaultIndex, anchor: &VaultNoteKey) -> Self {
        let grouped_incoming = index.grouped_backlinks_for(anchor);
        let mut incoming_vec = Vec::new();
        let mut incoming_seen = HashSet::new();
        for group in &grouped_incoming {
            if group.source != *anchor && incoming_seen.insert(group.source.clone()) {
                incoming_vec.push(group.source.clone());
            }
        }

        let mut outgoing_vec = Vec::new();
        let mut outgoing_seen = HashSet::new();
        let mut outgoing_excerpts: Vec<(VaultNoteKey, Option<String>, u32)> = Vec::new();
        let mut unresolved = 0usize;
        let mut ambiguous = 0usize;

        if let Some(note) = index.get_note(anchor) {
            for link in &note.links {
                match index.resolve_link(anchor, &link.raw_target) {
                    WikilinkResolution::Unique(target) => {
                        if target != *anchor && outgoing_seen.insert(target.clone()) {
                            outgoing_vec.push(target.clone());
                            outgoing_excerpts.push((
                                target,
                                link.excerpt.as_ref().map(|s| s.to_string()),
                                link.line,
                            ));
                        }
                    }
                    WikilinkResolution::Unresolved => unresolved += 1,
                    WikilinkResolution::Ambiguous(_) => ambiguous += 1,
                }
            }
        }

        let incoming_nodes = grouped_incoming
            .into_iter()
            .filter(|g| g.source != *anchor)
            .map(|g| StarRelationNode {
                title: g.source_title,
                path: g.source.path.as_unix_str().to_owned(),
                excerpt: g
                    .occurrences
                    .first()
                    .and_then(|o| o.link.excerpt.as_ref().map(|s| s.to_string())),
                line: g.occurrences.first().map(|o| o.link.line),
                is_mutual: outgoing_seen.contains(&g.source),
                key: g.source,
            })
            .collect();

        let outgoing_nodes = outgoing_excerpts
            .into_iter()
            .map(|(key, excerpt, line)| StarRelationNode {
                title: key.title(),
                path: key.path.as_unix_str().to_owned(),
                excerpt,
                line: Some(line),
                is_mutual: incoming_seen.contains(&key),
                key,
            })
            .collect();

        Self {
            incoming: Arc::from(incoming_vec),
            outgoing: Arc::from(outgoing_vec),
            incoming_nodes,
            outgoing_nodes,
            unresolved,
            ambiguous,
        }
    }

    /// 关联节点集合是否一致；只比较拓扑（节点身份），忽略摘录与行号刷新。
    fn same_node_sets(&self, other: &Self) -> bool {
        fn signature(nodes: &[StarRelationNode]) -> Vec<(usize, String)> {
            let mut signature: Vec<(usize, String)> = nodes
                .iter()
                .map(|node| {
                    (
                        node.key.worktree_id.to_usize(),
                        node.key.path.as_unix_str().to_owned(),
                    )
                })
                .collect();
            signature.sort();
            signature
        }
        signature(&self.incoming_nodes) == signature(&other.incoming_nodes)
            && signature(&self.outgoing_nodes) == signature(&other.outgoing_nodes)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HoveredSide {
    Incoming(usize),
    Outgoing(usize),
}

struct NoteRelations {
    workspace: WeakEntity<Workspace>,
    anchor: VaultNoteKey,
    graph: RelationGraph,
    mode: LinksViewMode,
    hovered: Option<HoveredSide>,
    page: usize,
    focus: FocusHandle,
    _index_subscription: Subscription,
}

impl NoteRelations {
    fn new(
        workspace: WeakEntity<Workspace>,
        index: Entity<MarkdownVaultIndex>,
        anchor: VaultNoteKey,
        cx: &mut Context<Self>,
    ) -> Self {
        let graph = RelationGraph::for_note(index.read(cx), &anchor);
        let subscription = cx.subscribe(&index, |view, index, _: &MarkdownIndexEvent, cx| {
            let new_graph = RelationGraph::for_note(index.read(cx), &view.anchor);
            // 关联节点集合未变时（可能只是链接位置或摘录刷新）保留当前页码。
            if !view.graph.same_node_sets(&new_graph) {
                view.page = 0;
            }
            view.graph = new_graph;
            cx.notify();
        });
        Self {
            workspace,
            anchor,
            graph,
            mode: LinksViewMode::StarChain,
            hovered: None,
            page: 0,
            focus: cx.focus_handle(),
            _index_subscription: subscription,
        }
    }

    fn open_neighbor(
        &mut self,
        key: &VaultNoteKey,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace.clone();
        let key = key.clone();
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| {
            open_note_at_line(&workspace, key, line, true, window, cx);
        });
    }

    fn total_star_pages(&self) -> usize {
        let max_side = self
            .graph
            .incoming_nodes
            .len()
            .max(self.graph.outgoing_nodes.len());
        max_side.div_ceil(STAR_PAGE_CAPACITY).max(1)
    }

    fn star_constellation(&self, width: Pixels, cx: &Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let status_colors = cx.theme().status();
        let canvas_w = (f32::from(width) - 32.0).max(520.0);
        let start = self.page * STAR_PAGE_CAPACITY;
        let incoming_slice: Vec<(usize, &StarRelationNode)> = self
            .graph
            .incoming_nodes
            .iter()
            .enumerate()
            .skip(start)
            .take(STAR_PAGE_CAPACITY)
            .collect();
        let outgoing_slice: Vec<(usize, &StarRelationNode)> = self
            .graph
            .outgoing_nodes
            .iter()
            .enumerate()
            .skip(start)
            .take(STAR_PAGE_CAPACITY)
            .collect();
        let max_rows = incoming_slice.len().max(outgoing_slice.len()).max(1);
        let canvas_h = (max_rows as f32 * 48.0).clamp(240.0, 420.0);

        let left_coords = radial_column_positions(incoming_slice.len(), canvas_w * 0.17, canvas_h);
        let right_coords =
            radial_column_positions(outgoing_slice.len(), canvas_w * 0.83, canvas_h);
        let center = point(px(canvas_w * 0.5), px(canvas_h * 0.5));

        let hovered = self.hovered;
        let accent = colors.text_accent;
        let info = status_colors.info;
        let left_lines: Vec<(GpuiPoint<Pixels>, bool, bool)> = left_coords
            .iter()
            .zip(incoming_slice.iter())
            .map(|(pt, (orig_ix, node))| {
                (
                    *pt,
                    hovered == Some(HoveredSide::Incoming(*orig_ix)),
                    node.is_mutual,
                )
            })
            .collect();
        let right_lines: Vec<(GpuiPoint<Pixels>, bool, bool)> = right_coords
            .iter()
            .zip(outgoing_slice.iter())
            .map(|(pt, (orig_ix, node))| {
                (
                    *pt,
                    hovered == Some(HoveredSide::Outgoing(*orig_ix)),
                    node.is_mutual,
                )
            })
            .collect();

        let orbits = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let origin = bounds.origin;
                let center_abs = origin + center;
                for (pt, active, is_mutual) in &left_lines {
                    let target = origin + *pt;
                    let stroke = if *active {
                        accent
                    } else if *is_mutual {
                        accent.alpha(0.55)
                    } else {
                        accent.alpha(0.28)
                    };
                    let mut path = PathBuilder::stroke(px(if *active { 2.0 } else { 1.3 }));
                    path.move_to(target);
                    path.cubic_bezier_to(
                        center_abs,
                        point(target.x + px(70.0), target.y),
                        point(center_abs.x - px(70.0), center_abs.y),
                    );
                    if let Ok(built) = path.build() {
                        window.paint_path(built, stroke);
                    }
                }
                for (pt, active, is_mutual) in &right_lines {
                    let target = origin + *pt;
                    let stroke = if *active {
                        info
                    } else if *is_mutual {
                        accent.alpha(0.55)
                    } else {
                        info.alpha(0.32)
                    };
                    let mut path = PathBuilder::stroke(px(if *active { 2.0 } else { 1.3 }));
                    path.move_to(center_abs);
                    path.cubic_bezier_to(
                        target,
                        point(center_abs.x + px(70.0), center_abs.y),
                        point(target.x - px(70.0), target.y),
                    );
                    if let Ok(built) = path.build() {
                        window.paint_path(built, stroke);
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let mut layer = div()
            .relative()
            .w(px(canvas_w))
            .h(px(canvas_h))
            .rounded_lg()
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.surface_background)
            .child(orbits)
            .child(
                div()
                    .absolute()
                    .left(center.x - px(84.0))
                    .top(center.y - px(32.0))
                    .w(px(168.0))
                    .px_3()
                    .py_2()
                    .rounded_full()
                    .border_1()
                    .border_color(accent.alpha(0.55))
                    .bg(colors.elevated_surface_background)
                    .child(
                        v_flex()
                            .items_center()
                            .child(
                                Label::new("✦ 当前笔记")
                                    .size(LabelSize::XSmall)
                                    .color(Color::Accent),
                            )
                            .child(
                                Label::new(self.anchor.title())
                                    .weight(FontWeight::SEMIBOLD)
                                    .truncate(),
                            ),
                    ),
            );

        for (pt, (orig_ix, node)) in left_coords.iter().zip(incoming_slice.iter()) {
            layer = layer.child(self.star_satellite_pill(
                *pt,
                *orig_ix,
                node,
                HoveredSide::Incoming(*orig_ix),
                Color::Accent,
                cx,
            ));
        }
        for (pt, (orig_ix, node)) in right_coords.iter().zip(outgoing_slice.iter()) {
            layer = layer.child(self.star_satellite_pill(
                *pt,
                *orig_ix,
                node,
                HoveredSide::Outgoing(*orig_ix),
                Color::Info,
                cx,
            ));
        }

        let hover_info = self.hovered_summary(cx);
        let total_pages = self.total_star_pages();
        v_flex()
            .gap_2()
            .child(layer)
            .child(hover_info)
            .when(total_pages > 1, |root| {
                root.child(
                    h_flex()
                        .justify_end()
                        .gap_1()
                        .child(
                            Label::new(format!("第 {} / {} 页", self.page + 1, total_pages))
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            Button::new("relations-prev-page", "上一页")
                                .size(ButtonSize::Compact)
                                .disabled(self.page == 0)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.page = view.page.saturating_sub(1);
                                    view.hovered = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("relations-next-page", "下一页")
                                .size(ButtonSize::Compact)
                                .disabled(self.page + 1 >= total_pages)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if view.page + 1 < total_pages {
                                        view.page += 1;
                                        view.hovered = None;
                                        cx.notify();
                                    }
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn star_satellite_pill(
        &self,
        pt: GpuiPoint<Pixels>,
        orig_ix: usize,
        node: &StarRelationNode,
        side: HoveredSide,
        color: Color,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let is_hovered = self.hovered == Some(side);
        let key = node.key.clone();
        let line = node.line;
        let glyph = if node.is_mutual { "◈" } else { "✦" };
        let pill_id = match side {
            HoveredSide::Incoming(_) => ("rel-star-in", orig_ix),
            HoveredSide::Outgoing(_) => ("rel-star-out", orig_ix),
        };
        div()
            .id(pill_id)
            .absolute()
            .left(pt.x - px(82.0))
            .top(pt.y - px(16.0))
            .w(px(164.0))
            .h(px(32.0))
            .px_2p5()
            .flex()
            .items_center()
            .gap_1()
            .rounded_full()
            .border_1()
            .border_color(if is_hovered {
                colors.text_accent
            } else {
                colors.border
            })
            .bg(if is_hovered {
                colors.ghost_element_selected
            } else {
                colors.elevated_surface_background
            })
            .cursor_pointer()
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                let next = if *hovered {
                    Some(side)
                } else if view.hovered == Some(side) {
                    None
                } else {
                    view.hovered
                };
                if view.hovered != next {
                    view.hovered = next;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.open_neighbor(&key, line, window, cx);
            }))
            .child(Label::new(glyph).size(LabelSize::XSmall).color(color))
            .child(
                Label::new(node.title.clone())
                    .size(LabelSize::Small)
                    .weight(FontWeight::MEDIUM)
                    .truncate(),
            )
            .into_any_element()
    }

    fn hovered_summary(&self, cx: &Context<Self>) -> AnyElement {
        let node = match self.hovered {
            Some(HoveredSide::Incoming(ix)) => self
                .graph
                .incoming_nodes
                .get(ix)
                .map(|n| ("反链", n)),
            Some(HoveredSide::Outgoing(ix)) => self
                .graph
                .outgoing_nodes
                .get(ix)
                .map(|n| ("出链", n)),
            None => None,
        };
        let colors = cx.theme().colors();
        let text = match node {
            Some((kind, n)) => {
                let mutual = if n.is_mutual { " · 互链" } else { "" };
                let excerpt = n
                    .excerpt
                    .as_deref()
                    .map(|ex| format!(" — {ex}"))
                    .unwrap_or_default();
                format!("{kind}{mutual} · {}{excerpt}", n.path)
            }
            None => format!(
                "反链 {} 篇 · 出链 {} 篇（悬停星点查看摘录，点击跳转）",
                self.graph.incoming_nodes.len(),
                self.graph.outgoing_nodes.len()
            ),
        };
        h_flex()
            .px_3()
            .py_1p5()
            .rounded_md()
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.panel_background)
            .child(Label::new(text).size(LabelSize::Small).color(Color::Muted).truncate())
            .into_any_element()
    }

    fn node_group(
        &self,
        title: &'static str,
        nodes: Arc<[VaultNoteKey]>,
        is_compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let owner = cx.weak_entity();
        let count = nodes.len();
        v_flex()
            .min_w_0()
            .when(is_compact, |group| group.w_full())
            .when(!is_compact, |group| group.flex_1())
            .rounded_lg()
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.surface_background)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .child(
                        Label::new(title)
                            .weight(FontWeight::SEMIBOLD)
                            .truncate(),
                    )
                    .child(
                        Label::new(count.to_string())
                            .color(Color::Muted)
                            .size(LabelSize::Small),
                    ),
            )
            .when(count == 0, |group| {
                group.child(
                    div().px_3().pb_3().child(
                        Label::new("暂无关联笔记")
                            .color(Color::Muted)
                            .size(LabelSize::Small),
                    ),
                )
            })
            .when(count > 0, |group| {
                group.child(
                    uniform_list(title, count, move |range, _, _| {
                        nodes[range.clone()]
                            .iter()
                            .enumerate()
                            .map(|(offset, key)| {
                                let owner = owner.clone();
                                let key = key.clone();
                                let path = key.path.as_unix_str().to_owned();
                                v_flex()
                                    .h(NODE_HEIGHT)
                                    .px_2()
                                    .child(
                                        Button::new(
                                            ("relation-note", range.start + offset),
                                            key.title(),
                                        )
                                        .size(ButtonSize::Default)
                                        .style(ButtonStyle::Subtle)
                                        .full_width()
                                        .aria_label(format!("打开笔记 {path}"))
                                        .tooltip(Tooltip::text(path.clone()))
                                        .on_click(
                                            move |_, window, cx| {
                                                owner
                                                    .update(cx, |view, cx| {
                                                        view.open_neighbor(&key, None, window, cx)
                                                    })
                                                    .log_err();
                                            },
                                        ),
                                    )
                                    .child(
                                        div().px_2().child(
                                            Label::new(path)
                                                .size(LabelSize::XSmall)
                                                .color(Color::Muted)
                                                .truncate(),
                                        ),
                                    )
                            })
                            .collect::<Vec<_>>()
                    })
                    .h(NODE_HEIGHT * count.min(VISIBLE_NODES) as f32),
                )
            })
    }

    fn booklet_graph(&self, is_compact: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let arrow = |has_links: bool| {
            Icon::new(if is_compact {
                IconName::ArrowDown
            } else {
                IconName::ArrowRight
            })
            .size(IconSize::Small)
            .color(if has_links {
                Color::Accent
            } else {
                Color::Muted
            })
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .when(is_compact, |layout| layout.flex_col())
            .child(self.node_group("引用此笔记", self.graph.incoming.clone(), is_compact, cx))
            .child(arrow(!self.graph.incoming.is_empty()))
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .p_3()
                    .rounded_lg()
                    .when(is_compact, |node| node.w_full())
                    .when(!is_compact, |node| node.w(px(168.)))
                    .border_1()
                    .border_color(colors.text_accent.alpha(0.35))
                    .bg(colors.text_accent.alpha(0.08))
                    .child(
                        Label::new("当前笔记")
                            .color(Color::Accent)
                            .size(LabelSize::Small),
                    )
                    .child(
                        Label::new(self.anchor.title())
                            .line_clamp(2)
                            .weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(arrow(!self.graph.outgoing.is_empty()))
            .child(self.node_group("此笔记引用", self.graph.outgoing.clone(), is_compact, cx))
    }
}

fn radial_column_positions(count: usize, x: f32, height: f32) -> Vec<GpuiPoint<Pixels>> {
    if count == 0 {
        return Vec::new();
    }
    let step = (height - 40.0) / (count as f32).max(1.0);
    (0..count)
        .map(|ix| {
            let y = 20.0 + step * (ix as f32 + 0.5);
            let frac = (y / height - 0.5).abs() * 2.0;
            let arc_shift = if x < height { frac * 24.0 } else { -frac * 24.0 };
            point(px(x + arc_shift), px(y))
        })
        .collect()
}

impl EventEmitter<DismissEvent> for NoteRelations {}
impl ModalView for NoteRelations {}

impl Focusable for NoteRelations {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NoteRelations {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let width = px(840.).min(viewport.width * 0.92);
        let is_compact = width < px(570.);
        let use_star_canvas = self.mode == LinksViewMode::StarChain && !is_compact;

        let mode_btn = |id: &'static str, label: &'static str, target: LinksViewMode| {
            let active = self.mode == target;
            Button::new(id, label)
                .size(ButtonSize::Compact)
                .style(if active {
                    ButtonStyle::Tinted(TintColor::Accent)
                } else {
                    ButtonStyle::Subtle
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.mode = target;
                    view.hovered = None;
                    cx.notify();
                }))
        };

        v_flex()
            .id("note-relations-dialog")
            .role(Role::Dialog)
            .aria_label("知识链")
            .key_context("NoteRelations")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .w(width)
            .max_h(viewport.height * 0.78)
            .elevation_3(cx)
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                Label::new("知识链")
                                    .size(LabelSize::Large)
                                    .weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                h_flex()
                                    .p_0p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(cx.theme().colors().border_variant)
                                    .gap_0p5()
                                    .child(mode_btn("rel-mode-star", "星链图", LinksViewMode::StarChain))
                                    .child(mode_btn("rel-mode-booklet", "书册列表", LinksViewMode::Booklet)),
                            ),
                    )
                    .child(
                        IconButton::new("note-relations-close", IconName::Close)
                            .aria_label("关闭知识链")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    ),
            )
            .child(
                v_flex()
                    .id("note-relations-content")
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .gap_3()
                    .child(if use_star_canvas {
                        self.star_constellation(width, cx)
                    } else {
                        self.booklet_graph(is_compact, cx).into_any_element()
                    })
                    .when(self.graph.unresolved + self.graph.ambiguous > 0, |body| {
                        body.child(
                            Label::new(format!(
                                "{} 条链接未找到目标 · {} 条链接存在同名笔记",
                                self.graph.unresolved, self.graph.ambiguous,
                            ))
                            .color(Color::Muted)
                            .size(LabelSize::Small),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use util::rel_path::rel_path;

    #[test]
    fn graph_uses_resolved_note_keys_and_counts_broken_links() {
        let note = |path| VaultNoteKey {
            worktree_id: project::WorktreeId::from_usize(1),
            path: Arc::from(rel_path(path)),
        };
        let focal = note("中心.md");
        let incoming = note("来源.md");
        let outgoing = note("目录/目标.md");
        let mut index = MarkdownVaultIndex::new();
        index.upsert_note_source(
            focal.clone(),
            "[[中心]] [[目录/目标]] [[目录/目标|目标]] [[同名]] [[缺失]]",
        );
        index.upsert_note_source(incoming.clone(), "[[中心]] [[中心]]");
        for key in [outgoing.clone(), note("a/同名.md"), note("b/同名.md")] {
            index.upsert_note_source(key, "");
        }
        let graph = RelationGraph::for_note(&index, &focal);
        assert_eq!(graph.incoming.as_ref(), [incoming]);
        assert_eq!(graph.outgoing.as_ref(), [outgoing]);
        assert_eq!((graph.unresolved, graph.ambiguous), (1, 1));
    }

    #[test]
    fn radial_positions_stay_within_canvas_bounds() {
        let positions = radial_column_positions(12, 120.0, 360.0);
        assert_eq!(positions.len(), 12);
        for pt in positions {
            assert!(f32::from(pt.y) >= 16.0 && f32::from(pt.y) <= 344.0);
        }
    }
}
