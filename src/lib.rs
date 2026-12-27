//! BAKE ROUTER: an independent road-routing core.
//!
//! This crate operates on a directed road graph. It does not depend on
//! Valhalla, OSRM, GraphHopper, or an external routing service.

pub mod osm_import;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::error::Error;
use std::fmt;

/// A point in the road graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub id: u64,
    pub latitude: f64,
    pub longitude: f64,
}

/// A directed, car-accessible road segment.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub id: u64,
    pub from: u64,
    pub to: u64,
    pub distance_m: u64,
    pub speed_kph: u16,
    pub road_name: Option<String>,
}

/// Route optimization objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMode {
    Shortest,
    Fastest,
}

/// A calculated route.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub node_ids: Vec<u64>,
    pub edge_ids: Vec<u64>,
    pub distance_m: u64,
    pub estimated_seconds: u64,
}

/// Errors returned by graph construction and route calculation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingError {
    DuplicateNode(u64),
    DuplicateEdge(u64),
    MissingNode(u64),
    MissingEdge(u64),
    InvalidSpeed(u64),
    NoRoute { from: u64, to: u64 },
}

impl fmt::Display for RoutingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateNode(id) => write!(f, "duplicate node id: {id}"),
            Self::DuplicateEdge(id) => write!(f, "duplicate edge id: {id}"),
            Self::MissingNode(id) => write!(f, "graph references missing node: {id}"),
            Self::MissingEdge(id) => write!(f, "unknown edge id: {id}"),
            Self::InvalidSpeed(id) => write!(f, "edge speed exceeds supported limit: {id}"),
            Self::NoRoute { from, to } => write!(f, "no route from {from} to {to}"),
        }
    }
}

impl Error for RoutingError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct State {
    node_id: u64,
    incoming_edge: Option<u64>,
}

/// Directed road graph with explicit turn restrictions.
#[derive(Debug, Default)]
pub struct RoadGraph {
    nodes: HashMap<u64, Node>,
    edges: HashMap<u64, Edge>,
    outgoing: HashMap<u64, Vec<u64>>,
    prohibited_turns: HashSet<(u64, u64)>,
    only_turns: HashMap<u64, HashSet<u64>>,
}

impl RoadGraph {
    /// Build a graph and validate all node and edge identifiers.
    pub fn new(nodes: Vec<Node>, edges: Vec<Edge>) -> Result<Self, RoutingError> {
        let mut graph = Self::default();

        for node in nodes {
            if graph.nodes.insert(node.id, node).is_some() {
                return Err(RoutingError::DuplicateNode(node.id));
            }
        }

        for edge in edges {
            if graph.edges.contains_key(&edge.id) {
                return Err(RoutingError::DuplicateEdge(edge.id));
            }
            if !graph.nodes.contains_key(&edge.from) {
                return Err(RoutingError::MissingNode(edge.from));
            }
            if !graph.nodes.contains_key(&edge.to) {
                return Err(RoutingError::MissingNode(edge.to));
            }
            if edge.speed_kph > 300 {
                return Err(RoutingError::InvalidSpeed(edge.id));
            }
            graph.outgoing.entry(edge.from).or_default().push(edge.id);
            graph.edges.insert(edge.id, edge);
        }

        Ok(graph)
    }

    /// Forbid taking to_edge immediately after from_edge.
    pub fn prohibit_turn(&mut self, from_edge: u64, to_edge: u64) -> Result<(), RoutingError> {
        let from = self.edges.get(&from_edge).ok_or(RoutingError::MissingEdge(from_edge))?;
        let to = self.edges.get(&to_edge).ok_or(RoutingError::MissingEdge(to_edge))?;
        if from.to != to.from {
            return Err(RoutingError::NoRoute { from: from.to, to: to.from });
        }
        self.prohibited_turns.insert((from_edge, to_edge));
        Ok(())
    }

    /// Require the next edge after from_edge to be one of allowed_to_edges.
    /// This models OSM only_* restrictions at a via node.
    pub fn require_only_turn(
        &mut self,
        from_edge: u64,
        allowed_to_edges: &[u64],
    ) -> Result<(), RoutingError> {
        let from = self.edges.get(&from_edge).ok_or(RoutingError::MissingEdge(from_edge))?;
        if allowed_to_edges.is_empty() {
            return Err(RoutingError::NoRoute { from: from.to, to: from.to });
        }
        let mut allowed = HashSet::with_capacity(allowed_to_edges.len());
        for edge_id in allowed_to_edges {
            let edge = self.edges.get(edge_id).ok_or(RoutingError::MissingEdge(*edge_id))?;
            if edge.from != from.to {
                return Err(RoutingError::NoRoute { from: from.to, to: edge.from });
            }
            allowed.insert(*edge_id);
        }
        self.only_turns.insert(from_edge, allowed);
        Ok(())
    }

    /// Find the nearest road-graph node to a geographic coordinate.
    /// Returns the node ID and straight-line snap distance in metres.
    pub fn nearest_node(&self, latitude: f64, longitude: f64) -> Option<(u64, u64)> {
        if !latitude.is_finite() || !longitude.is_finite()
            || !(-90.0..=90.0).contains(&latitude)
            || !(-180.0..=180.0).contains(&longitude)
        {
            return None;
        }
        self.nodes.values()
            .map(|node| (node.id, haversine_m(latitude, longitude, node.latitude, node.longitude)))
            .min_by_key(|(_, distance)| *distance)
    }

    /// Return the closest road nodes, ordered by straight-line snap distance.
    /// Keeping several candidates lets the caller avoid snapping onto an isolated road.
    pub fn nearest_nodes(&self, latitude: f64, longitude: f64, limit: usize) -> Vec<(u64, u64)> {
        if limit == 0 || !latitude.is_finite() || !longitude.is_finite()
            || !(-90.0..=90.0).contains(&latitude)
            || !(-180.0..=180.0).contains(&longitude)
        {
            return Vec::new();
        }
        let mut nearest: Vec<(u64, u64)> = Vec::with_capacity(limit);
        for node in self.nodes.values() {
            let candidate = (node.id, haversine_m(latitude, longitude, node.latitude, node.longitude));
            let position = nearest.iter().position(|item| candidate.1 < item.1).unwrap_or(nearest.len());
            if position < limit {
                nearest.insert(position, candidate);
                if nearest.len() > limit {
                    nearest.pop();
                }
            } else if nearest.len() < limit {
                nearest.push(candidate);
            }
        }
        nearest
    }

    /// Calculate a route using A* and a straight-line distance heuristic.
    pub fn route(&self, from: u64, to: u64, mode: RouteMode) -> Result<Route, RoutingError> {
        let start_node = self.nodes.get(&from).ok_or(RoutingError::MissingNode(from))?;
        let goal_node = self.nodes.get(&to).ok_or(RoutingError::MissingNode(to))?;

        if from == to {
            return Ok(Route {
                node_ids: vec![from],
                edge_ids: Vec::new(),
                distance_m: 0,
                estimated_seconds: 0,
            });
        }

        // Heap entries: estimated total cost, cost so far, node, incoming edge.
        let start = State { node_id: from, incoming_edge: None };
        let mut open = BinaryHeap::new();
        let mut best_cost: HashMap<State, u64> = HashMap::new();
        let mut previous: HashMap<State, (State, u64)> = HashMap::new();

        best_cost.insert(start, 0);
        open.push(Reverse((heuristic(start_node, goal_node, mode), 0_u64, from, None)));

        let mut reached: Option<State> = None;

        while let Some(Reverse((_estimated, cost, node_id, incoming_edge))) = open.pop() {
            let state = State { node_id, incoming_edge };
            if best_cost.get(&state).copied() != Some(cost) {
                continue;
            }
            if node_id == to {
                reached = Some(state);
                break;
            }

            if let Some(edge_ids) = self.outgoing.get(&node_id) {
                for edge_id in edge_ids {
                    if let Some(previous_edge) = incoming_edge {
                        if self.prohibited_turns.contains(&(previous_edge, *edge_id)) {
                            continue;
                        }
                        if let Some(allowed) = self.only_turns.get(&previous_edge) {
                            if !allowed.contains(edge_id) {
                                continue;
                            }
                        }
                    }

                    let edge = &self.edges[edge_id];
                    if mode == RouteMode::Fastest && edge.speed_kph == 0 {
                        continue;
                    }
                    let step_cost = match mode {
                        RouteMode::Shortest => edge.distance_m,
                        RouteMode::Fastest => travel_time_millis(edge),
                    };
                    let next_cost = cost.saturating_add(step_cost);
                    let next = State { node_id: edge.to, incoming_edge: Some(*edge_id) };

                    if next_cost < best_cost.get(&next).copied().unwrap_or(u64::MAX) {
                        best_cost.insert(next, next_cost);
                        previous.insert(next, (state, *edge_id));
                        let next_node = &self.nodes[&edge.to];
                        let estimate = next_cost.saturating_add(heuristic(next_node, goal_node, mode));
                        open.push(Reverse((estimate, next_cost, edge.to, Some(*edge_id))));
                    }
                }
            }
        }

        let mut state = reached.ok_or(RoutingError::NoRoute { from, to })?;
        let mut edge_ids = Vec::new();
        let mut node_ids = vec![to];

        while state != start {
            let (prior, edge_id) = previous[&state];
            edge_ids.push(edge_id);
            node_ids.push(prior.node_id);
            state = prior;
        }
        edge_ids.reverse();
        node_ids.reverse();

        let mut distance_m = 0_u64;
        let mut estimated_seconds = 0_u64;
        for edge_id in &edge_ids {
            let edge = &self.edges[edge_id];
            distance_m = distance_m.saturating_add(edge.distance_m);
            estimated_seconds = estimated_seconds.saturating_add(travel_time_seconds(edge));
        }

        Ok(Route { node_ids, edge_ids, distance_m, estimated_seconds })
    }
}

fn travel_time_seconds(edge: &Edge) -> u64 {
    if edge.speed_kph == 0 {
        return u64::MAX / 4;
    }
    let numerator = edge.distance_m.saturating_mul(36);
    let denominator = u64::from(edge.speed_kph).saturating_mul(10);
    numerator.saturating_add(denominator - 1) / denominator
}

fn travel_time_millis(edge: &Edge) -> u64 {
    travel_time_seconds(edge).saturating_mul(1_000)
}

fn heuristic(from: &Node, to: &Node, mode: RouteMode) -> u64 {
    let distance = haversine_m(from.latitude, from.longitude, to.latitude, to.longitude);
    match mode {
        RouteMode::Shortest => distance,
        // 300 km/h is the maximum accepted graph speed in this initial core.
        RouteMode::Fastest => distance.saturating_mul(12),
    }
}

fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> u64 {
    let radius_m = 6_371_000.0_f64;
    let lat1 = lat1.to_radians();
    let lat2 = lat2.to_radians();
    let d_lat = (lat2 - lat1).sin() / 2.0;
    let d_lon = (lon2 - lon1).to_radians().sin() / 2.0;
    let a = d_lat * d_lat + lat1.cos() * lat2.cos() * d_lon * d_lon;
    let distance = 2.0 * radius_m * a.sqrt().asin();
    if distance.is_finite() && distance > 0.0 { distance.floor() as u64 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_graph() -> RoadGraph {
        RoadGraph::new(
            vec![
                Node { id: 1, latitude: 0.0, longitude: 0.0 },
                Node { id: 2, latitude: 0.0, longitude: 0.01 },
                Node { id: 3, latitude: 0.01, longitude: 0.01 },
                Node { id: 4, latitude: 0.0, longitude: 0.02 },
            ],
            vec![
                Edge { id: 10, from: 1, to: 2, distance_m: 1_000, speed_kph: 30, road_name: Some("A".into()) },
                Edge { id: 11, from: 2, to: 4, distance_m: 1_000, speed_kph: 30, road_name: Some("A".into()) },
                Edge { id: 12, from: 1, to: 3, distance_m: 1_600, speed_kph: 100, road_name: Some("B".into()) },
                Edge { id: 13, from: 3, to: 4, distance_m: 1_600, speed_kph: 100, road_name: Some("B".into()) },
            ],
        ).unwrap()
    }

    #[test]
    fn shortest_mode_chooses_shorter_road() {
        let graph = sample_graph();
        let route = graph.route(1, 4, RouteMode::Shortest).unwrap();
        assert_eq!(route.edge_ids, vec![10, 11]);
        assert_eq!(route.distance_m, 2_000);
    }

    #[test]
    fn fastest_mode_chooses_faster_road() {
        let graph = sample_graph();
        let route = graph.route(1, 4, RouteMode::Fastest).unwrap();
        assert_eq!(route.edge_ids, vec![12, 13]);
        assert_eq!(route.distance_m, 3_200);
    }

    #[test]
    fn prohibited_turn_is_respected() {
        let mut graph = sample_graph();
        graph.prohibit_turn(10, 11).unwrap();
        let route = graph.route(1, 4, RouteMode::Shortest).unwrap();
        assert_eq!(route.edge_ids, vec![12, 13]);
    }

    #[test]
    fn only_turn_restriction_rejects_other_outgoing_edges() {
        let mut graph = sample_graph();
        // Keep this shortcut local to the only-turn test.
        let illegal_exit = Edge { id: 14, from: 2, to: 4, distance_m: 100, speed_kph: 100, road_name: Some("C".into()) };
        graph.outgoing.entry(2).or_default().push(illegal_exit.id);
        graph.edges.insert(illegal_exit.id, illegal_exit);
        graph.require_only_turn(10, &[11]).unwrap();
        let route = graph.route(1, 4, RouteMode::Shortest).unwrap();
        assert_eq!(route.edge_ids, vec![10, 11]);
    }

    #[test]
    fn only_turn_restriction_requires_connected_edges() {
        let mut graph = sample_graph();
        assert!(graph.require_only_turn(10, &[13]).is_err());
    }

    #[test]
    fn nearest_node_rejects_invalid_coordinates() {
        let graph = sample_graph();
        assert_eq!(graph.nearest_node(f64::NAN, 0.0), None);
        assert_eq!(graph.nearest_node(91.0, 0.0), None);
    }

    #[test]
    fn same_start_and_destination_is_zero_length() {
        let graph = sample_graph();
        let route = graph.route(1, 1, RouteMode::Shortest).unwrap();
        assert_eq!(route.distance_m, 0);
        assert_eq!(route.estimated_seconds, 0);
        assert_eq!(route.node_ids, vec![1]);
    }
}
