use std::{
    collections::HashMap,
    f32::consts::{FRAC_PI_2, PI},
    sync::Arc,
};

use project::markdown_index::{MarkdownVaultIndex, VaultNoteKey, WikilinkResolution};

pub(super) const MAX_GRAPH_NODES: usize = 24;
/// Above this many neighbors, labels would overlap in a ~240px wide sidebar,
/// so only the hovered node keeps its label.
pub(super) const MAX_LABELED_NODES: usize = 12;
const NODES_PER_ARC: usize = 6;
const OUTER_ARC_RADIUS: f32 = 0.37;
const ARC_RADIUS_STEP: f32 = 0.065;
const SECTOR_ANGLES: [f32; 4] = [PI, -FRAC_PI_2, 0., FRAC_PI_2];
const MAX_SECTOR_HALF_ANGLE: f32 = PI / 5.;
const PREFERRED_NODE_ANGLE_STEP: f32 = PI / 4.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum LinkDirection {
    Incoming,
    Mutual,
    Outgoing,
    Ambiguous,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum GraphNodeTarget {
    Note(VaultNoteKey),
    /// A `[[link]]` in the current note whose target matches several notes.
    Ambiguous,
    /// A `[[link]]` in the current note whose target does not exist yet.
    Unresolved {
        raw_target: String,
    },
}

#[derive(Clone, Debug)]
pub(super) struct GraphNode {
    pub title: String,
    pub path_label: Option<String>,
    pub excerpt: Option<Arc<str>>,
    pub direction: LinkDirection,
    pub target: GraphNodeTarget,
    /// Incoming and mutual nodes jump to the line in the neighbor that links here;
    /// ambiguous and unresolved nodes jump to the line in the current note.
    pub jump_line: Option<u32>,
    pub reference_count: usize,
}

#[derive(Clone, Debug, Default)]
pub(super) struct LocalGraph {
    pub nodes: Vec<GraphNode>,
    pub hidden_count: usize,
    pub incoming_count: usize,
    pub outgoing_count: usize,
    pub mutual_count: usize,
}

impl LocalGraph {
    pub(super) fn for_note(index: &MarkdownVaultIndex, anchor: &VaultNoteKey) -> Self {
        let mut nodes = Vec::new();
        let mut incoming_by_source = HashMap::new();
        for group in index.grouped_backlinks_for(anchor) {
            if group.source == *anchor {
                continue;
            }
            let first = group.occurrences.first().map(|occurrence| &occurrence.link);
            incoming_by_source.insert(group.source.clone(), nodes.len());
            nodes.push(GraphNode {
                title: group.source_title,
                path_label: Some(group.source.path.as_unix_str().to_owned()),
                excerpt: first.and_then(|link| link.excerpt.clone()),
                direction: LinkDirection::Incoming,
                jump_line: first.map(|link| link.line),
                reference_count: group.occurrences.len(),
                target: GraphNodeTarget::Note(group.source),
            });
        }

        let mut outgoing_by_target: HashMap<VaultNoteKey, usize> = HashMap::new();
        let mut broken_by_target: HashMap<String, usize> = HashMap::new();
        let links = index
            .get_note(anchor)
            .map(|note| note.links.as_slice())
            .unwrap_or_default();
        for link in links {
            match index.resolve_link(anchor, &link.raw_target) {
                WikilinkResolution::Unique(target) if target == *anchor => {}
                WikilinkResolution::Unique(target) => {
                    if let Some(&ix) = incoming_by_source.get(&target) {
                        let node = &mut nodes[ix];
                        if node.direction == LinkDirection::Incoming {
                            node.direction = LinkDirection::Mutual;
                        }
                    } else if let Some(&ix) = outgoing_by_target.get(&target) {
                        nodes[ix].reference_count += 1;
                    } else {
                        outgoing_by_target.insert(target.clone(), nodes.len());
                        nodes.push(GraphNode {
                            title: target.title(),
                            path_label: Some(target.path.as_unix_str().to_owned()),
                            excerpt: link.excerpt.clone(),
                            direction: LinkDirection::Outgoing,
                            jump_line: None,
                            reference_count: 1,
                            target: GraphNodeTarget::Note(target),
                        });
                    }
                }
                resolution => {
                    let (direction, target) = match resolution {
                        WikilinkResolution::Ambiguous(_) => {
                            (LinkDirection::Ambiguous, GraphNodeTarget::Ambiguous)
                        }
                        _ => (
                            LinkDirection::Unresolved,
                            GraphNodeTarget::Unresolved {
                                raw_target: link.raw_target.clone(),
                            },
                        ),
                    };
                    if let Some(&ix) = broken_by_target.get(&link.normalized_target) {
                        nodes[ix].reference_count += 1;
                        continue;
                    }
                    broken_by_target.insert(link.normalized_target.clone(), nodes.len());
                    nodes.push(GraphNode {
                        title: broken_link_title(link.display.as_deref(), &link.raw_target),
                        path_label: None,
                        excerpt: link.excerpt.clone(),
                        direction,
                        jump_line: Some(link.line),
                        reference_count: 1,
                        target,
                    });
                }
            }
        }

        let count = |direction| {
            nodes
                .iter()
                .filter(|node| node.direction == direction)
                .count()
        };
        let incoming_count = count(LinkDirection::Incoming);
        let mutual_count = count(LinkDirection::Mutual);
        let outgoing_count = count(LinkDirection::Outgoing);
        nodes.sort_by(|a, b| {
            a.direction
                .cmp(&b.direction)
                .then(b.reference_count.cmp(&a.reference_count))
        });
        let hidden_count = nodes.len().saturating_sub(MAX_GRAPH_NODES);
        nodes.truncate(MAX_GRAPH_NODES);
        Self {
            nodes,
            hidden_count,
            incoming_count: incoming_count + mutual_count,
            outgoing_count: outgoing_count + mutual_count,
            mutual_count,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

fn broken_link_title(display: Option<&str>, raw_target: &str) -> String {
    display
        .unwrap_or(raw_target)
        .trim_end_matches(".markdown")
        .trim_end_matches(".md")
        .to_string()
}

fn sector_index(direction: LinkDirection) -> usize {
    match direction {
        LinkDirection::Incoming => 0,
        LinkDirection::Mutual => 1,
        LinkDirection::Outgoing => 2,
        LinkDirection::Ambiguous | LinkDirection::Unresolved => 3,
    }
}

/// Places each relationship in a fixed sector of the square canvas.
pub(super) fn sector_positions(nodes: &[GraphNode]) -> Vec<(f32, f32)> {
    let mut sector_sizes = [0; SECTOR_ANGLES.len()];
    for node in nodes {
        sector_sizes[sector_index(node.direction)] += 1;
    }

    let mut placed = [0; SECTOR_ANGLES.len()];
    nodes
        .iter()
        .map(|node| {
            let sector = sector_index(node.direction);
            let ordinal = placed[sector];
            placed[sector] += 1;
            position_in_sector(SECTOR_ANGLES[sector], sector_sizes[sector], ordinal)
        })
        .collect()
}

fn position_in_sector(center_angle: f32, sector_size: usize, ordinal: usize) -> (f32, f32) {
    let arc = ordinal / NODES_PER_ARC;
    let arc_size = (sector_size - arc * NODES_PER_ARC).min(NODES_PER_ARC);
    let intervals = arc_size.saturating_sub(1) as f32;
    let step = PREFERRED_NODE_ANGLE_STEP.min(2. * MAX_SECTOR_HALF_ANGLE / intervals.max(1.));
    let angle_offset = (ordinal % NODES_PER_ARC) as f32 - intervals / 2.;
    let angle = center_angle + step * angle_offset;
    let radius = OUTER_ARC_RADIUS - arc as f32 * ARC_RADIUS_STEP;
    (0.5 + radius * angle.cos(), 0.5 + radius * angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;
    use util::rel_path::rel_path;

    fn note(path: &str) -> VaultNoteKey {
        VaultNoteKey {
            worktree_id: project::WorktreeId::from_usize(1),
            path: Arc::from(rel_path(path)),
        }
    }

    #[test]
    fn local_graph_merges_directions_and_keeps_broken_links() {
        let focal = note("中心.md");
        let mut index = MarkdownVaultIndex::new();
        index.upsert_note_source(
            focal.clone(),
            "[[双向]] [[目录/出链]] [[目录/出链|别名]] [[同名]] [[缺失]] [[缺失]] [[中心]]",
        );
        index.upsert_note_source(note("双向.md"), "[[中心]]");
        index.upsert_note_source(note("来源.md"), "[[中心]] 再次 [[中心]]");
        for key in ["目录/出链.md", "a/同名.md", "b/同名.md"] {
            index.upsert_note_source(note(key), "");
        }

        let graph = LocalGraph::for_note(&index, &focal);
        let summary = graph
            .nodes
            .iter()
            .map(|node| (node.title.as_str(), node.direction, node.reference_count))
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            [
                ("来源", LinkDirection::Incoming, 2),
                ("双向", LinkDirection::Mutual, 1),
                ("出链", LinkDirection::Outgoing, 2),
                ("同名", LinkDirection::Ambiguous, 1),
                ("缺失", LinkDirection::Unresolved, 2),
            ]
        );
        assert_eq!(
            (
                graph.incoming_count,
                graph.outgoing_count,
                graph.mutual_count
            ),
            (2, 2, 1)
        );
        assert_eq!(graph.nodes[0].jump_line, Some(0));
        assert_eq!(graph.nodes[2].jump_line, None);
        assert_eq!(
            graph.nodes[4].target,
            GraphNodeTarget::Unresolved {
                raw_target: "缺失".to_string()
            }
        );
        assert_eq!(graph.hidden_count, 0);
    }

    #[test]
    fn local_graph_caps_visible_nodes() {
        let focal = note("中心.md");
        let mut index = MarkdownVaultIndex::new();
        index.upsert_note_source(focal.clone(), "");
        for ix in 0..MAX_GRAPH_NODES + 5 {
            index.upsert_note_source(note(&format!("来源{ix}.md")), "[[中心]]");
        }
        let graph = LocalGraph::for_note(&index, &focal);
        assert_eq!(graph.nodes.len(), MAX_GRAPH_NODES);
        assert_eq!(graph.hidden_count, 5);
        assert_eq!(graph.incoming_count, MAX_GRAPH_NODES + 5);
    }

    fn graph_node(direction: LinkDirection) -> GraphNode {
        GraphNode {
            title: String::new(),
            path_label: None,
            excerpt: None,
            direction,
            target: GraphNodeTarget::Ambiguous,
            jump_line: None,
            reference_count: 1,
        }
    }

    fn assert_direction_sector(direction: LinkDirection, (x, y): (f32, f32)) {
        let horizontal = x - 0.5;
        let vertical = y - 0.5;
        let is_in_sector = match direction {
            LinkDirection::Incoming => -horizontal > vertical.abs(),
            LinkDirection::Mutual => -vertical > horizontal.abs(),
            LinkDirection::Outgoing => horizontal > vertical.abs(),
            LinkDirection::Ambiguous | LinkDirection::Unresolved => vertical > horizontal.abs(),
        };
        assert!(is_in_sector, "{direction:?} at ({x}, {y})");
        assert!((0.12..=0.88).contains(&x) && (0.12..=0.88).contains(&y));
    }

    #[test]
    fn graph_positions_use_fixed_sectors_for_single_and_mixed_relationships() {
        let directions = [
            LinkDirection::Incoming,
            LinkDirection::Mutual,
            LinkDirection::Outgoing,
            LinkDirection::Ambiguous,
            LinkDirection::Unresolved,
        ];
        for direction in directions {
            let positions = sector_positions(&[graph_node(direction)]);
            assert_direction_sector(direction, positions[0]);
        }

        let mut nodes = directions.map(graph_node).to_vec();
        nodes.extend((nodes.len()..MAX_GRAPH_NODES).map(|_| graph_node(LinkDirection::Outgoing)));
        for (node, position) in nodes.iter().zip(sector_positions(&nodes)) {
            assert_direction_sector(node.direction, position);
        }
    }

    #[test]
    fn graph_positions_keep_twenty_four_nodes_on_separate_points_in_one_sector() {
        let nodes = (0..MAX_GRAPH_NODES)
            .map(|_| graph_node(LinkDirection::Incoming))
            .collect::<Vec<_>>();
        let positions = sector_positions(&nodes);
        for (index, &(x, y)) in positions.iter().enumerate() {
            assert_direction_sector(LinkDirection::Incoming, (x, y));
            for &(other_x, other_y) in &positions[..index] {
                assert!((x - other_x).hypot(y - other_y) >= 0.04);
            }
        }
    }
}
