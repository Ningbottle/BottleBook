pub(super) type GraphPoint = (f32, f32);

const CENTER: GraphPoint = (0.5, 0.5);
const MIN_NODE_COORDINATE: f32 = 0.07;
const MAX_NODE_COORDINATE: f32 = 0.93;
const BASE_NODE_SPACING: f32 = 0.12;
const SPRING_PULL: f32 = 0.085;
const VELOCITY_DAMPING: f32 = 0.72;
const REPULSION: f32 = 0.23;
const FOCUS_REACTION: f32 = 0.30;
const DRAG_REACTION: f32 = 0.20;
const NEIGHBOR_FOLLOW: f32 = 0.72;
const MAX_MOTION_FRAMES: usize = 60;
const STABLE_MOVEMENT: f32 = 0.00015;
const STABLE_FRAMES: usize = 3;
const MIN_ZOOM: f32 = 0.65;
const MAX_ZOOM: f32 = 2.8;
const PAN_LIMIT: f32 = 0.85;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum GraphScale {
    Small,
    #[default]
    Medium,
    Large,
}

impl GraphScale {
    fn factor(self) -> f32 {
        match self {
            Self::Small => 0.72,
            Self::Medium => 1.,
            Self::Large => 1.32,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct GraphOptions {
    pub link_length: GraphScale,
    pub spacing: GraphScale,
}

#[derive(Clone, Copy)]
pub(super) enum GraphVertex {
    Focus,
    Neighbor(usize),
}

impl GraphVertex {
    fn index(self) -> usize {
        match self {
            Self::Focus => 0,
            Self::Neighbor(index) => index + 1,
        }
    }
}

struct NodePosition {
    anchor: GraphPoint,
    position: GraphPoint,
    velocity: GraphPoint,
}

impl NodePosition {
    fn new(anchor: GraphPoint) -> Self {
        Self {
            anchor,
            position: anchor,
            velocity: (0., 0.),
        }
    }
}

pub(super) struct GraphLayout {
    options: GraphOptions,
    nodes: Vec<NodePosition>,
    dragged: Option<usize>,
    frames_remaining: usize,
    stable_frames: usize,
    pan: GraphPoint,
    zoom: f32,
}

impl Default for GraphLayout {
    fn default() -> Self {
        Self {
            options: GraphOptions::default(),
            nodes: vec![NodePosition::new(CENTER)],
            dragged: None,
            frames_remaining: 0,
            stable_frames: 0,
            pan: (0., 0.),
            zoom: 1.,
        }
    }
}

impl GraphLayout {
    pub fn set_anchors(&mut self, anchors: Vec<GraphPoint>) {
        self.nodes = std::iter::once(CENTER)
            .chain(anchors)
            .map(NodePosition::new)
            .collect();
        self.dragged = None;
        self.pan = (0., 0.);
        self.zoom = 1.;
        self.wake_motion();
    }

    pub fn reset(&mut self) {
        self.options = GraphOptions::default();
        self.set_anchors(self.nodes.iter().skip(1).map(|node| node.anchor).collect());
    }

    pub fn options(&self) -> GraphOptions {
        self.options
    }

    pub fn set_options(&mut self, options: GraphOptions) {
        self.options = options;
        self.wake_motion();
    }

    pub fn center(&self) -> GraphPoint {
        self.project(self.nodes[0].position)
    }

    pub fn positions(&self) -> impl Iterator<Item = GraphPoint> + '_ {
        self.nodes
            .iter()
            .skip(1)
            .map(|node| self.project(node.position))
    }

    pub fn pan_by(&mut self, delta: GraphPoint) {
        self.pan = bound_pan((self.pan.0 + delta.0, self.pan.1 + delta.1));
    }

    pub fn zoom_by(&mut self, delta: f32) {
        let new_zoom = (self.zoom * delta.exp()).clamp(MIN_ZOOM, MAX_ZOOM);
        let ratio = new_zoom / self.zoom;
        self.zoom = new_zoom;
        self.pan = bound_pan((self.pan.0 * ratio, self.pan.1 * ratio));
    }

    pub fn drag_node(&mut self, vertex: GraphVertex, delta: GraphPoint) {
        let index = vertex.index();
        let Some(node) = self.nodes.get_mut(index) else {
            return;
        };
        node.position = bound_node((
            node.position.0 + delta.0 / self.zoom,
            node.position.1 + delta.1 / self.zoom,
        ));
        node.velocity = (0., 0.);
        self.dragged = Some(index);
        self.wake_motion();
    }

    pub fn dragged_neighbor(&self) -> Option<usize> {
        self.dragged.and_then(|index| index.checked_sub(1))
    }

    pub fn release_node(&mut self) -> bool {
        if self.dragged.take().is_none() {
            return false;
        }
        self.wake_motion();
        true
    }

    pub fn is_moving(&self) -> bool {
        self.frames_remaining > 0
    }

    pub fn settle_immediately(&mut self) {
        while self.advance() {}
    }

    pub fn advance(&mut self) -> bool {
        if !self.is_moving() {
            return false;
        }

        let spacing = BASE_NODE_SPACING * self.options.spacing.factor();
        let link_factor = self.options.link_length.factor();
        let focus_target = self.focus_target(link_factor);
        let focus_offset = (
            (self.nodes[0].position.0 - CENTER.0) * NEIGHBOR_FOLLOW,
            (self.nodes[0].position.1 - CENTER.1) * NEIGHBOR_FOLLOW,
        );
        let next = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                if self.dragged == Some(index) {
                    return node.position;
                }
                let target = if index == 0 {
                    focus_target
                } else {
                    let anchor = scaled_anchor(node.anchor, link_factor);
                    (anchor.0 + focus_offset.0, anchor.1 + focus_offset.1)
                };
                next_position(index, &self.nodes, target, spacing)
            })
            .collect::<Vec<_>>();

        let mut largest_movement = 0.0_f32;
        for (node, position) in self.nodes.iter_mut().zip(next) {
            node.velocity = (position.0 - node.position.0, position.1 - node.position.1);
            largest_movement = largest_movement.max(node.velocity.0.hypot(node.velocity.1));
            node.position = position;
        }

        self.frames_remaining -= 1;
        if largest_movement < STABLE_MOVEMENT {
            self.stable_frames += 1;
        } else {
            self.stable_frames = 0;
        }
        if self.stable_frames >= STABLE_FRAMES {
            self.frames_remaining = 0;
        }
        true
    }

    fn wake_motion(&mut self) {
        self.stable_frames = 0;
        self.frames_remaining = if self.nodes.len() > 1 {
            MAX_MOTION_FRAMES
        } else {
            0
        };
    }

    fn focus_target(&self, link_factor: f32) -> GraphPoint {
        // The links tug on the focal note, which in turn moves the other neighbors.
        let distributed = FOCUS_REACTION / (self.nodes.len() - 1).max(1) as f32;
        self.nodes
            .iter()
            .enumerate()
            .skip(1)
            .fold(CENTER, |(x, y), (index, node)| {
                let anchor = scaled_anchor(node.anchor, link_factor);
                let pull = distributed
                    + if self.dragged == Some(index) {
                        DRAG_REACTION
                    } else {
                        0.
                    };
                (
                    x + (node.position.0 - anchor.0) * pull,
                    y + (node.position.1 - anchor.1) * pull,
                )
            })
    }

    fn project(&self, position: GraphPoint) -> GraphPoint {
        (
            CENTER.0 + (position.0 - CENTER.0) * self.zoom + self.pan.0,
            CENTER.1 + (position.1 - CENTER.1) * self.zoom + self.pan.1,
        )
    }
}

fn scaled_anchor(anchor: GraphPoint, factor: f32) -> GraphPoint {
    (
        CENTER.0 + (anchor.0 - CENTER.0) * factor,
        CENTER.1 + (anchor.1 - CENTER.1) * factor,
    )
}

fn next_position(
    index: usize,
    nodes: &[NodePosition],
    target: GraphPoint,
    spacing: f32,
) -> GraphPoint {
    let node = &nodes[index];
    let (x, y) = node.position;
    let mut next = (
        x + (target.0 - x) * SPRING_PULL + node.velocity.0 * VELOCITY_DAMPING,
        y + (target.1 - y) * SPRING_PULL + node.velocity.1 * VELOCITY_DAMPING,
    );
    for (other_index, other) in nodes.iter().enumerate() {
        if other_index == index {
            continue;
        }
        let (dx, dy) = (x - other.position.0, y - other.position.1);
        let distance = dx.hypot(dy);
        if distance >= spacing {
            continue;
        }
        let direction = if distance > f32::EPSILON {
            (dx / distance, dy / distance)
        } else {
            let (dx, dy) = (
                node.anchor.0 - other.anchor.0,
                node.anchor.1 - other.anchor.1,
            );
            let length = dx.hypot(dy);
            if length <= f32::EPSILON {
                continue;
            }
            (dx / length, dy / length)
        };
        let push = (spacing - distance) * REPULSION;
        next.0 += direction.0 * push;
        next.1 += direction.1 * push;
    }
    bound_node(next)
}

fn bound_node((x, y): GraphPoint) -> GraphPoint {
    (
        x.clamp(MIN_NODE_COORDINATE, MAX_NODE_COORDINATE),
        y.clamp(MIN_NODE_COORDINATE, MAX_NODE_COORDINATE),
    )
}

fn bound_pan((x, y): GraphPoint) -> GraphPoint {
    (
        x.clamp(-PAN_LIMIT, PAN_LIMIT),
        y.clamp(-PAN_LIMIT, PAN_LIMIT),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbor_follows_pointer_then_returns_with_the_connected_nodes() {
        let mut graph = GraphLayout::default();
        graph.set_anchors(vec![(0.2, 0.5), (0.8, 0.5)]);
        graph.settle_immediately();

        graph.drag_node(GraphVertex::Neighbor(0), (0.6, 0.));
        assert_eq!(graph.dragged_neighbor(), Some(0));
        assert!((graph.positions().next().unwrap().0 - 0.8).abs() < 0.001);
        assert_eq!(graph.center(), CENTER);
        assert!(graph.advance());
        assert!(graph.center().0 > CENTER.0);
        assert!(graph.positions().nth(1).unwrap().0 > 0.8);
        assert!((graph.positions().next().unwrap().0 - 0.8).abs() < 0.001);

        assert!(graph.release_node());
        assert!(graph.advance());
        let first_step = graph.positions().next().unwrap().0;
        assert!((0.2..0.8).contains(&first_step));
        graph.settle_immediately();
        assert!((graph.positions().next().unwrap().0 - 0.2).abs() < 0.003);
        assert!((graph.center().0 - CENTER.0).abs() < 0.003);
        assert!(!graph.is_moving());
    }

    #[test]
    fn dragging_the_focus_moves_its_neighbors() {
        let mut graph = GraphLayout::default();
        graph.set_anchors(vec![(0.2, 0.5), (0.8, 0.5)]);
        graph.drag_node(GraphVertex::Focus, (0., 0.2));
        assert_eq!(graph.center(), (0.5, 0.7));
        graph.advance();
        assert!(graph.positions().all(|(_, y)| y > 0.5));

        graph.release_node();
        graph.settle_immediately();
        assert!((graph.center().1 - CENTER.1).abs() < 0.003);
        assert!(graph.positions().all(|(_, y)| (y - 0.5).abs() < 0.003));
    }

    #[test]
    fn link_length_pan_and_zoom_change_the_projected_geometry() {
        let mut graph = GraphLayout::default();
        graph.set_anchors(vec![(0.25, 0.5)]);
        graph.set_options(GraphOptions {
            link_length: GraphScale::Large,
            spacing: GraphScale::Large,
        });
        graph.settle_immediately();
        assert!(graph.positions().next().unwrap().0 < 0.25);
        graph.set_options(GraphOptions {
            link_length: GraphScale::Small,
            ..GraphOptions::default()
        });
        graph.settle_immediately();
        assert!(graph.positions().next().unwrap().0 > 0.25);
        let unpanned = graph.center();
        graph.pan_by((0.15, 0.));
        assert!((graph.center().0 - unpanned.0 - 0.15).abs() < 0.001);
        graph.zoom_by(2.);
        assert_eq!(graph.zoom, MAX_ZOOM);
        graph.reset();
        assert_eq!(graph.center(), CENTER);
        assert_eq!(graph.options(), GraphOptions::default());
    }
}
