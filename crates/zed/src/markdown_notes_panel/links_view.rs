use std::{cell::Cell, ops::Range, rc::Rc};

use gpui::{
    Anchor, AnyElement, App, Bounds, Context, DragMoveEvent, Entity, EntityId, FontWeight,
    HighlightStyle, Hsla, MouseButton, PathBuilder, PinchEvent, Pixels, Point as GpuiPoint, Role,
    ScrollEvent, StyledText, WeakEntity, Window, canvas, div, point, prelude::*, px, relative,
};
use project::{
    Project,
    markdown_index::{MarkdownVaultIndex, VaultNoteKey, safe_vault_note_rel_path},
};
use theme::ActiveTheme as _;
use ui::{
    ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, ContextMenu, IconButton,
    IconName, IconPosition, IconSize, Label, LabelCommon as _, LabelSize, PopoverMenu, Tooltip,
    h_flex, v_flex,
};
use util::{ResultExt as _, rel_path::RelPath};
use workspace::Workspace;

use super::{
    InspectorPage, MarkdownNotesPanel, OpenRelations,
    graph_layout::{GraphLayout, GraphOptions, GraphPoint, GraphScale, GraphVertex},
    local_graph::{
        GraphNode, GraphNodeTarget, LinkDirection, LocalGraph, MAX_LABELED_NODES, sector_positions,
    },
};

pub(super) use crate::note_calendar::note_ops::open_note_at_line;

const CENTER_DOT: Pixels = px(14.);
const NODE_DOT: Pixels = px(9.);
const NODE_LABEL_WIDTH: Pixels = px(76.);
const CENTER_LABEL_WIDTH: Pixels = px(112.);
const ARROW_LENGTH: f32 = 6.;
const ARROW_HALF_WIDTH: f32 = 3.;
const SCROLL_ZOOM_RATE: f32 = 0.004;
const SCROLL_LINE_HEIGHT: Pixels = px(20.);

#[derive(Default)]
pub(super) struct LinksViewState {
    hovered_node: Option<usize>,
    graph: Option<(VaultNoteKey, Rc<LocalGraph>)>,
    needs_refresh: bool,
    layout: GraphLayout,
    frame_pending: bool,
    revision: u64,
}

impl LinksViewState {
    pub(super) fn invalidate(&mut self) {
        self.needs_refresh = true;
    }

    fn graph_for(&mut self, index: &MarkdownVaultIndex, anchor: &VaultNoteKey) -> Rc<LocalGraph> {
        if let Some((key, graph)) = &self.graph
            && key == anchor
            && !self.needs_refresh
        {
            return graph.clone();
        }

        let graph = Rc::new(LocalGraph::for_note(index, anchor));
        let can_keep_layout = self.graph.as_ref().is_some_and(|(key, previous)| {
            key == anchor
                && previous.nodes.len() == graph.nodes.len()
                && previous
                    .nodes
                    .iter()
                    .zip(&graph.nodes)
                    .all(|(before, after)| {
                        before.direction == after.direction
                            && before.target == after.target
                            && before.title == after.title
                    })
        });
        if !can_keep_layout {
            self.layout.set_anchors(sector_positions(&graph.nodes));
            self.hovered_node = None;
            self.revision = self.revision.wrapping_add(1);
        }
        self.needs_refresh = false;
        self.graph = Some((anchor.clone(), graph.clone()));
        graph
    }
}

#[derive(Clone, Copy)]
enum GraphDragTarget {
    Canvas,
    Node(GraphVertex),
}

struct GraphDrag {
    panel_id: EntityId,
    revision: u64,
    target: GraphDragTarget,
    last_pointer: Cell<GpuiPoint<Pixels>>,
}

impl GraphDrag {
    fn new(
        panel: &MarkdownNotesPanel,
        target: GraphDragTarget,
        cx: &Context<MarkdownNotesPanel>,
    ) -> Self {
        Self {
            panel_id: cx.entity_id(),
            revision: panel.links_view.revision,
            target,
            last_pointer: Cell::new(GpuiPoint::default()),
        }
    }

    fn start(
        &self,
        _: GpuiPoint<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<gpui::Empty> {
        self.last_pointer.set(window.mouse_position());
        cx.new(|_| gpui::Empty)
    }
}

fn move_graph(
    panel: &mut MarkdownNotesPanel,
    event: &DragMoveEvent<GraphDrag>,
    _: &mut Window,
    cx: &mut Context<MarkdownNotesPanel>,
) {
    let drag = event.drag(cx);
    if drag.panel_id != cx.entity_id()
        || drag.revision != panel.links_view.revision
        || event.bounds.size.width <= Pixels::ZERO
        || event.bounds.size.height <= Pixels::ZERO
    {
        return;
    }
    let previous = drag.last_pointer.replace(event.event.position);
    let offset = event.event.position - previous;
    if offset == GpuiPoint::default() {
        return;
    }
    let delta = (
        offset.x / event.bounds.size.width,
        offset.y / event.bounds.size.height,
    );
    match drag.target {
        GraphDragTarget::Canvas => panel.links_view.layout.pan_by(delta),
        GraphDragTarget::Node(vertex) => panel.links_view.layout.drag_node(vertex, delta),
    }
    cx.notify();
}

fn update_graph_motion(
    panel: &mut MarkdownNotesPanel,
    window: &Window,
    cx: &Context<MarkdownNotesPanel>,
) {
    let view = &mut panel.links_view;
    if !cx.is_dragging::<GraphDrag>() {
        view.layout.release_node();
    }
    if cx.reduce_motion() {
        view.layout.settle_immediately();
        return;
    }
    if view.frame_pending || !view.layout.is_moving() {
        return;
    }

    view.frame_pending = true;
    let panel = cx.weak_entity();
    window.on_next_frame(move |_, cx| {
        _ = panel.update(cx, |panel, cx| {
            panel.links_view.frame_pending = false;
            if panel.page == InspectorPage::Links && panel.links_view.layout.advance() {
                cx.notify();
            }
        });
    });
}

pub(super) fn render_links_page(
    panel: &mut MarkdownNotesPanel,
    window: &Window,
    cx: &mut Context<MarkdownNotesPanel>,
) -> AnyElement {
    let Some(anchor) = panel.active_note_key.clone() else {
        return Label::new("打开笔记以查看链接")
            .color(Color::Muted)
            .into_any_element();
    };
    let index = panel.project.read(cx).markdown_index();
    let graph = panel.links_view.graph_for(index.read(cx), &anchor);
    update_graph_motion(panel, window, cx);
    let hovered = panel
        .links_view
        .layout
        .dragged_neighbor()
        .or(panel.links_view.hovered_node)
        .filter(|ix| *ix < graph.nodes.len());

    v_flex()
        .gap_2()
        .child(graph_header(panel, &graph, cx))
        .child(render_graph_canvas(panel, &anchor, &graph, hovered, cx))
        .child(hover_summary(&anchor, &graph, hovered, cx))
        .into_any_element()
}

fn graph_header(
    panel: &MarkdownNotesPanel,
    graph: &LocalGraph,
    cx: &Context<MarkdownNotesPanel>,
) -> AnyElement {
    let mut summary = format!(
        "链入 {} · 链出 {}",
        graph.incoming_count, graph.outgoing_count
    );
    if graph.mutual_count > 0 {
        summary.push_str(&format!(" · 互链 {}", graph.mutual_count));
    }
    if graph.hidden_count > 0 {
        summary.push_str(&format!(" · 另有 {} 个未显示", graph.hidden_count));
    }
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_1()
        .child(
            Label::new(summary)
                .size(LabelSize::XSmall)
                .color(Color::Muted)
                .truncate(),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .when(!graph.is_empty(), |tools| {
                    tools.child(graph_layout_menu(panel.links_view.layout.options(), cx))
                })
                .child(
                    IconButton::new("local-graph-expand", IconName::Maximize)
                        .size(ButtonSize::Compact)
                        .icon_size(IconSize::XSmall)
                        .style(ButtonStyle::Subtle)
                        .aria_label("在知识链中查看全部")
                        .tooltip(Tooltip::text("在知识链中查看全部"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(OpenRelations), cx);
                        }),
                ),
        )
        .into_any_element()
}

fn graph_layout_menu(
    options: GraphOptions,
    cx: &Context<MarkdownNotesPanel>,
) -> PopoverMenu<ContextMenu> {
    let panel = cx.weak_entity();
    PopoverMenu::new("local-graph-layout")
        .anchor(Anchor::TopRight)
        .trigger_with_tooltip(
            IconButton::new("local-graph-layout-button", IconName::Settings)
                .size(ButtonSize::Compact)
                .icon_size(IconSize::XSmall)
                .style(ButtonStyle::Subtle)
                .aria_label("调整关系图布局"),
            Tooltip::text("调整关系图布局"),
        )
        .menu(move |window, cx| {
            let panel = panel.clone();
            Some(ContextMenu::build(window, cx, move |menu, _, _| {
                let scales = [
                    ("短", GraphScale::Small),
                    ("适中", GraphScale::Medium),
                    ("长", GraphScale::Large),
                ];
                let menu =
                    scales
                        .into_iter()
                        .fold(menu.header("连线长度"), |menu, (label, scale)| {
                            let panel = panel.clone();
                            menu.toggleable_entry(
                                label,
                                options.link_length == scale,
                                IconPosition::Start,
                                None,
                                move |_, cx| {
                                    panel
                                        .update(cx, |panel, cx| {
                                            let layout = &mut panel.links_view.layout;
                                            layout.set_options(GraphOptions {
                                                link_length: scale,
                                                ..layout.options()
                                            });
                                            cx.notify();
                                        })
                                        .log_err();
                                },
                            )
                        });
                let spacings = [
                    ("紧凑", GraphScale::Small),
                    ("适中", GraphScale::Medium),
                    ("疏朗", GraphScale::Large),
                ];
                let menu = spacings.into_iter().fold(
                    menu.separator().header("节点间距"),
                    |menu, (label, scale)| {
                        let panel = panel.clone();
                        menu.toggleable_entry(
                            label,
                            options.spacing == scale,
                            IconPosition::Start,
                            None,
                            move |_, cx| {
                                panel
                                    .update(cx, |panel, cx| {
                                        let layout = &mut panel.links_view.layout;
                                        layout.set_options(GraphOptions {
                                            spacing: scale,
                                            ..layout.options()
                                        });
                                        cx.notify();
                                    })
                                    .log_err();
                            },
                        )
                    },
                );
                menu.separator()
                    .entry("重置布局和视图", None, move |_, cx| {
                        panel
                            .update(cx, |panel, cx| {
                                panel.links_view.layout.reset();
                                cx.notify();
                            })
                            .log_err();
                    })
            }))
        })
}

struct EdgeSpec {
    position: (f32, f32),
    direction: LinkDirection,
    is_hovered: bool,
}

fn render_graph_canvas(
    panel: &MarkdownNotesPanel,
    anchor: &VaultNoteKey,
    graph: &LocalGraph,
    hovered: Option<usize>,
    cx: &mut Context<MarkdownNotesPanel>,
) -> AnyElement {
    let colors = cx.theme().colors();
    let positions: Vec<_> = panel.links_view.layout.positions().collect();
    let center = panel.links_view.layout.center();
    let edges = positions
        .iter()
        .zip(&graph.nodes)
        .enumerate()
        .map(|(ix, (position, node))| EdgeSpec {
            position: *position,
            direction: node.direction,
            is_hovered: hovered == Some(ix),
        })
        .collect::<Vec<_>>();
    let edge = colors
        .text_muted
        .alpha(if hovered.is_some() { 0.15 } else { 0.42 });
    let edge_colors = EdgeColors {
        normal: edge,
        mutual: edge,
        hovered: colors.text_accent,
    };
    let edges_layer = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_edges(bounds, center, &edges, &edge_colors, window),
    )
    .absolute()
    .size_full();

    let show_all_labels = graph.nodes.len() <= MAX_LABELED_NODES;
    let release_node = |panel: &mut MarkdownNotesPanel,
                        _: &gpui::MouseUpEvent,
                        _: &mut Window,
                        cx: &mut Context<MarkdownNotesPanel>| {
        if panel.links_view.layout.release_node() {
            cx.notify();
        }
    };
    let mut layer = div()
        .id("local-graph")
        .relative()
        .w_full()
        .when(graph.is_empty(), |layer| layer.h(px(120.)))
        .when(!graph.is_empty(), |layer| {
            layer
                .aspect_ratio(1.)
                .cursor_grab()
                .on_drag(
                    GraphDrag::new(panel, GraphDragTarget::Canvas, cx),
                    GraphDrag::start,
                )
                .on_drag_move(cx.listener(move_graph))
                .on_mouse_up(MouseButton::Left, cx.listener(release_node))
                .on_mouse_up_out(MouseButton::Left, cx.listener(release_node))
                .on_scroll(cx.listener(|panel, event: &ScrollEvent, _, cx| {
                    let delta = f32::from(event.delta.pixel_delta(SCROLL_LINE_HEIGHT).y);
                    if delta != 0. {
                        panel.links_view.layout.zoom_by(delta * SCROLL_ZOOM_RATE);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .on_pinch(cx.listener(|panel, event: &PinchEvent, _, cx| {
                    panel.links_view.layout.zoom_by(event.delta);
                    cx.stop_propagation();
                    cx.notify();
                }))
        })
        .overflow_hidden()
        .child(edges_layer);

    for (ix, (node, position)) in graph.nodes.iter().zip(positions).enumerate() {
        let show_label = show_all_labels || hovered == Some(ix);
        layer = layer.child(render_node(
            panel, anchor, ix, node, position, hovered, show_label, cx,
        ));
    }
    layer
        .child(render_center(panel, anchor, center, !graph.is_empty(), cx))
        .when(graph.is_empty(), |layer| {
            layer.child(
                div()
                    .absolute()
                    .bottom_2()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        Label::new("还没有链入或链出")
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    ),
            )
        })
        .into_any_element()
}

fn render_center(
    panel: &MarkdownNotesPanel,
    anchor: &VaultNoteKey,
    position: GraphPoint,
    can_drag: bool,
    cx: &Context<MarkdownNotesPanel>,
) -> AnyElement {
    let colors = cx.theme().colors();
    anchored_at(
        position,
        CENTER_LABEL_WIDTH,
        CENTER_DOT,
        v_flex()
            .id("local-graph-focus")
            .when(can_drag, |focus| {
                focus.cursor_grab().on_drag(
                    GraphDrag::new(panel, GraphDragTarget::Node(GraphVertex::Focus), cx),
                    GraphDrag::start,
                )
            })
            .items_center()
            .gap_0p5()
            .child(div().size(CENTER_DOT).rounded_full().bg(colors.text))
            .child(
                Label::new(anchor.title())
                    .size(LabelSize::Small)
                    .weight(FontWeight::SEMIBOLD)
                    .truncate(),
            ),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    panel: &MarkdownNotesPanel,
    anchor: &VaultNoteKey,
    ix: usize,
    node: &GraphNode,
    position: (f32, f32),
    hovered: Option<usize>,
    show_label: bool,
    cx: &mut Context<MarkdownNotesPanel>,
) -> AnyElement {
    let colors = cx.theme().colors();
    let is_hovered = hovered == Some(ix);
    let is_dimmed = hovered.is_some() && !is_hovered;
    let base = match node.direction {
        LinkDirection::Ambiguous => cx.theme().status().warning,
        _ => colors.text_muted,
    };
    let fill = if is_hovered { colors.text_accent } else { base };
    let fill = if is_dimmed { fill.alpha(0.35) } else { fill };
    let is_unresolved = node.direction == LinkDirection::Unresolved;
    let dot = div().size(NODE_DOT).rounded_full().map(|dot| {
        if is_unresolved {
            dot.border_1()
                .border_color(fill)
                .bg(colors.panel_background)
        } else {
            dot.bg(fill)
        }
    });
    let label_color = if is_hovered {
        Color::Default
    } else if is_dimmed || is_unresolved {
        Color::Disabled
    } else {
        Color::Muted
    };

    let workspace = panel.workspace.clone();
    let project = panel.project.clone();
    let anchor = anchor.clone();
    let target = node.target.clone();
    let jump_line = node.jump_line;
    let element = v_flex()
        .id(("local-graph-node", ix))
        .role(Role::Button)
        .aria_label(format!(
            "{} {}",
            direction_label(node.direction),
            node.title
        ))
        .items_center()
        .gap_0p5()
        .cursor_grab()
        .on_drag(
            GraphDrag::new(panel, GraphDragTarget::Node(GraphVertex::Neighbor(ix)), cx),
            GraphDrag::start,
        )
        .on_hover(cx.listener(move |panel, is_hovering: &bool, _, cx| {
            let current = panel.links_view.hovered_node;
            let next = match (*is_hovering, current) {
                (true, _) => Some(ix),
                (false, Some(current)) if current == ix => None,
                (false, current) => current,
            };
            if next != current {
                panel.links_view.hovered_node = next;
                cx.notify();
            }
        }))
        .on_click(move |_, window, cx| match &target {
            GraphNodeTarget::Note(key) => {
                open_note_at_line(&workspace, key.clone(), jump_line, true, window, cx)
            }
            GraphNodeTarget::Ambiguous => {
                open_note_at_line(&workspace, anchor.clone(), jump_line, true, window, cx)
            }
            GraphNodeTarget::Unresolved { raw_target } => {
                create_unresolved_note(&workspace, &project, &anchor, raw_target, window, cx)
            }
        })
        .child(dot)
        .when(show_label, |element| {
            element.child(
                Label::new(node.title.clone())
                    .size(LabelSize::XSmall)
                    .color(label_color)
                    .truncate(),
            )
        });
    anchored_at(position, NODE_LABEL_WIDTH, NODE_DOT, element)
}

/// Places `content` so the center of its leading dot lands on `position`,
/// given as fractions of the graph's size.
fn anchored_at(
    position: (f32, f32),
    width: Pixels,
    dot: Pixels,
    content: impl IntoElement,
) -> AnyElement {
    div()
        .absolute()
        .left(relative(position.0))
        .top(relative(position.1))
        .size_0()
        .child(
            div()
                .absolute()
                .left(-width / 2.)
                .top(-dot / 2.)
                .w(width)
                .flex()
                .justify_center()
                .child(content),
        )
        .into_any_element()
}

struct EdgeColors {
    normal: Hsla,
    mutual: Hsla,
    hovered: Hsla,
}

fn paint_edges(
    bounds: Bounds<Pixels>,
    center: GraphPoint,
    edges: &[EdgeSpec],
    colors: &EdgeColors,
    window: &mut Window,
) {
    let at = |(x, y): (f32, f32)| {
        point(
            bounds.origin.x + bounds.size.width * x,
            bounds.origin.y + bounds.size.height * y,
        )
    };
    let center = at(center);
    let center_gap = f32::from(CENTER_DOT) / 2. + 3.;
    let node_gap = f32::from(NODE_DOT) / 2. + 2.;
    for edge in edges {
        let node = at(edge.position);
        let color = if edge.is_hovered {
            colors.hovered
        } else if edge.direction == LinkDirection::Mutual {
            colors.mutual
        } else {
            colors.normal
        };
        let width = px(if edge.is_hovered { 1.6 } else { 0.8 });
        let (from, from_gap, to, to_gap) = match edge.direction {
            LinkDirection::Incoming => (node, node_gap, center, center_gap),
            _ => (center, center_gap, node, node_gap),
        };
        let Some((start, end, unit)) = trimmed_segment(from, from_gap, to, to_gap) else {
            continue;
        };
        let mut line = PathBuilder::stroke(width);
        if edge.direction == LinkDirection::Unresolved {
            line = line.dash_array(&[px(3.), px(3.)]);
        }
        line.move_to(start);
        line.line_to(end);
        if let Ok(path) = line.build() {
            window.paint_path(path, color);
        }
        paint_arrow(end, unit, color, window);
        if edge.direction == LinkDirection::Mutual {
            paint_arrow(start, (-unit.0, -unit.1), color, window);
        }
    }
}

fn trimmed_segment(
    from: GpuiPoint<Pixels>,
    from_gap: f32,
    to: GpuiPoint<Pixels>,
    to_gap: f32,
) -> Option<(GpuiPoint<Pixels>, GpuiPoint<Pixels>, (f32, f32))> {
    let dx = f32::from(to.x - from.x);
    let dy = f32::from(to.y - from.y);
    let length = (dx * dx + dy * dy).sqrt();
    if length <= from_gap + to_gap + ARROW_LENGTH {
        return None;
    }
    let unit = (dx / length, dy / length);
    let start = point(
        from.x + px(unit.0 * from_gap),
        from.y + px(unit.1 * from_gap),
    );
    let end = point(to.x - px(unit.0 * to_gap), to.y - px(unit.1 * to_gap));
    Some((start, end, unit))
}

fn paint_arrow(tip: GpuiPoint<Pixels>, unit: (f32, f32), color: Hsla, window: &mut Window) {
    let base_x = f32::from(tip.x) - unit.0 * ARROW_LENGTH;
    let base_y = f32::from(tip.y) - unit.1 * ARROW_LENGTH;
    let normal = (-unit.1 * ARROW_HALF_WIDTH, unit.0 * ARROW_HALF_WIDTH);
    let mut arrow = PathBuilder::fill();
    arrow.add_polygon(
        &[
            tip,
            point(px(base_x + normal.0), px(base_y + normal.1)),
            point(px(base_x - normal.0), px(base_y - normal.1)),
        ],
        true,
    );
    if let Ok(path) = arrow.build() {
        window.paint_path(path, color);
    }
}

fn direction_label(direction: LinkDirection) -> &'static str {
    match direction {
        LinkDirection::Incoming => "链入",
        LinkDirection::Mutual => "互链",
        LinkDirection::Outgoing => "链出",
        LinkDirection::Ambiguous => "同名",
        LinkDirection::Unresolved => "未创建",
    }
}

fn hover_summary(
    anchor: &VaultNoteKey,
    graph: &LocalGraph,
    hovered: Option<usize>,
    cx: &App,
) -> AnyElement {
    let colors = cx.theme().colors();
    let Some(node) = hovered.and_then(|ix| graph.nodes.get(ix)) else {
        let hint = if graph.is_empty() {
            "在正文输入 [[笔记名]] 建立链接"
        } else {
            "拖动节点或画布，滚轮缩放"
        };
        return Label::new(hint)
            .size(LabelSize::XSmall)
            .color(Color::Muted)
            .into_any_element();
    };

    let action = match node.direction {
        LinkDirection::Unresolved => " · 点击新建",
        LinkDirection::Ambiguous => " · 点击跳到链接处消歧",
        _ => "",
    };
    let references = if node.reference_count > 1 {
        format!(" · {} 处", node.reference_count)
    } else {
        String::new()
    };
    let location = node
        .path_label
        .as_deref()
        .map(|path| format!(" · {path}"))
        .unwrap_or_default();
    let heading = format!(
        "{}{references}{location}{action}",
        direction_label(node.direction)
    );
    let needle = match node.direction {
        LinkDirection::Incoming | LinkDirection::Mutual => anchor.title(),
        _ => node.title.clone(),
    };

    v_flex()
        .w_full()
        .gap_0p5()
        .pt_1()
        .child(
            Label::new(node.title.clone())
                .size(LabelSize::Small)
                .weight(FontWeight::SEMIBOLD)
                .truncate(),
        )
        .child(
            Label::new(heading)
                .size(LabelSize::XSmall)
                .color(Color::Muted)
                .truncate(),
        )
        .when_some(node.excerpt.as_deref(), |summary, excerpt| {
            let highlights = find_highlight_ranges(excerpt, &needle)
                .into_iter()
                .map(|range| {
                    (
                        range,
                        HighlightStyle {
                            color: Some(colors.text_accent),
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>();
            summary.child(
                div()
                    .text_xs()
                    .text_color(colors.text_muted)
                    .line_clamp(3)
                    .child(StyledText::new(excerpt.to_string()).with_highlights(highlights)),
            )
        })
        .into_any_element()
}

pub(super) fn find_highlight_ranges(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    let needle = needle.trim();
    if needle.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut offset = 0usize;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        ranges.push(start..end);
        offset = end;
    }
    ranges
}

pub(super) fn create_unresolved_note(
    workspace: &WeakEntity<Workspace>,
    project: &gpui::Entity<Project>,
    from_key: &VaultNoteKey,
    raw_target: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let note_dir = from_key.path.parent().unwrap_or_else(|| RelPath::empty());
    let Some(rel_path) = safe_vault_note_rel_path(note_dir, raw_target) else {
        project.update(cx, |p, cx| {
            p.notify_toast(
                "markdown-link-invalid",
                format!("无法解析目标链接：{raw_target}"),
                cx,
            );
        });
        return;
    };
    crate::note_calendar::note_ops::create_note_exclusive(
        workspace,
        project,
        from_key.worktree_id,
        rel_path,
        "markdown-note-create-failed",
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn find_highlight_ranges_matches_multiple_cjk_occurrences() {
        let ranges = find_highlight_ranges("参见 [[设计手记]] 和 [[设计手记]]", "设计手记");
        assert_eq!(ranges.len(), 2);
        assert_eq!(
            &"参见 [[设计手记]] 和 [[设计手记]]"[ranges[0].clone()],
            "设计手记"
        );
    }

    #[gpui::test]
    async fn creating_unresolved_note_opens_it_without_reentering_workspace(
        cx: &mut TestAppContext,
    ) {
        let app_state = crate::zed::tests::init_test(cx);
        app_state
            .fs
            .as_fake()
            .insert_tree(
                "/vault",
                serde_json::json!({ "目录": { "来源.md": "[[新笔记]]\n" } }),
            )
            .await;
        let project =
            Project::test(app_state.fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
        cx.run_until_parked();

        let worktree_id = project.read_with(cx, |project, cx| {
            project
                .visible_worktrees(cx)
                .next()
                .expect("vault worktree")
                .read(cx)
                .id()
        });
        let from_key = VaultNoteKey {
            worktree_id,
            path: std::sync::Arc::from(util::rel_path::rel_path("目录/来源.md")),
        };
        let weak_workspace = workspace.downgrade();
        cx.update(|window, cx| {
            create_unresolved_note(&weak_workspace, &project, &from_key, "新笔记", window, cx);
        });
        cx.run_until_parked();

        let fs = app_state.fs.clone();
        assert!(
            fs.is_file(std::path::Path::new("/vault/目录/新笔记.md"))
                .await,
            "new note created next to the source note"
        );
        let active_path = workspace.read_with(cx, |workspace, cx| {
            workspace
                .active_item(cx)
                .and_then(|item| item.project_path(cx))
                .map(|path| path.path.as_unix_str().to_owned())
        });
        assert_eq!(active_path.as_deref(), Some("目录/新笔记.md"));
    }

    #[test]
    fn trimmed_segment_skips_overlapping_nodes() {
        let origin = point(px(0.), px(0.));
        assert!(trimmed_segment(origin, 8., point(px(10.), px(0.)), 8.).is_none());
        let (start, end, unit) =
            trimmed_segment(origin, 8., point(px(100.), px(0.)), 6.).expect("long edge");
        assert_eq!((start.x, end.x), (px(8.), px(94.)));
        assert_eq!(unit, (1., 0.));
    }
}
