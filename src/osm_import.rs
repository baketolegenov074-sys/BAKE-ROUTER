//! OpenStreetMap PBF import into the BAKE ROUTER road-graph file format.
//!
//! The importer is deliberately separate from routing. It reads only roads
//! usable by ordinary motor vehicles and preserves OSM node IDs and road names.

use osmpbfreader::{OsmId, OsmPbfReader, Way};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::Node;

const MAGIC: &[u8; 8] = b"BAKEROUT";
const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone)]
struct RoadWay {
    id: u64,
    node_ids: Vec<i64>,
    name: String,
    speed_kph: u16,
    direction: Direction,
    separated_level: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Both,
    Forward,
    Reverse,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportStats {
    pub source_ways: u64,
    pub road_ways: u64,
    pub graph_nodes: u64,
    pub directed_edges: u64,
    pub skipped_segments: u64,
    pub turn_restrictions: u64,
    pub barrier_segments: u64,
    pub blocked_barrier_edges: u64,
}

#[derive(Debug, Clone, Copy)]
struct EdgeRecord {
    id: u64,
    from: u64,
    to: u64,
    distance_m: u64,
    speed_kph: u16,
}

#[derive(Debug, Clone, Copy)]
struct TurnRestriction { from_way: i64, via_node: i64, to_way: i64, only: bool }

#[derive(Debug, Clone, Copy)]
struct BarrierSegment { a: (f64, f64), b: (f64, f64), a_is_way_end: bool, b_is_way_end: bool }

type RestrictionRecord = (u64, u64, bool);

/// Load a previously imported BAKE ROUTER graph file.
pub fn load_graph(path: &Path) -> Result<crate::RoadGraph, Box<dyn Error>> {
    let file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 24 {
        return Err("routing graph is shorter than its header".into());
    }
    let mut reader = BufReader::new(file);
    let mut magic = [0_u8; 8];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err("invalid BAKE ROUTER graph signature".into());
    }
    let version = read_u32(&mut reader)?;
    if version != FORMAT_VERSION {
        return Err(format!("unsupported graph format version: {version}").into());
    }
    let node_count = read_u64(&mut reader)?;
    let edge_count = read_u64(&mut reader)?;
    let minimum_size = 24_u64
        .checked_add(node_count.checked_mul(24).ok_or("node count overflows graph size")?)
        .and_then(|size| size.checked_add(edge_count.checked_mul(36)?))
        .ok_or("graph size overflows")?;
    if minimum_size > file_len {
        return Err("routing graph is truncated or has invalid record counts".into());
    }
    let node_capacity = usize::try_from(node_count).map_err(|_| "node count does not fit this platform")?;
    let edge_capacity = usize::try_from(edge_count).map_err(|_| "edge count does not fit this platform")?;
    let mut nodes = Vec::new();
    nodes.try_reserve(node_capacity)?;
    for _ in 0..node_count {
        let id = read_u64(&mut reader)?;
        let latitude = read_f64(&mut reader)?;
        let longitude = read_f64(&mut reader)?;
        if !latitude.is_finite() || !longitude.is_finite()
            || !(-90.0..=90.0).contains(&latitude)
            || !(-180.0..=180.0).contains(&longitude)
        {
            return Err(format!("invalid coordinates for graph node {id}").into());
        }
        nodes.push(crate::Node { id, latitude, longitude });
    }
    let mut edges = Vec::new();
    edges.try_reserve(edge_capacity)?;
    for _ in 0..edge_count {
        let id = read_u64(&mut reader)?;
        let from = read_u64(&mut reader)?;
        let to = read_u64(&mut reader)?;
        let distance_m = read_u64(&mut reader)?;
        let mut speed_bytes = [0_u8; 2];
        reader.read_exact(&mut speed_bytes)?;
        let speed_kph = u16::from_le_bytes(speed_bytes);
        let mut length_bytes = [0_u8; 2];
        reader.read_exact(&mut length_bytes)?;
        let name_length = u16::from_le_bytes(length_bytes) as usize;
        let mut name_bytes = vec![0_u8; name_length];
        reader.read_exact(&mut name_bytes)?;
        let road_name = String::from_utf8(name_bytes)
            .map_err(|_| format!("edge {id} has an invalid UTF-8 road name"))?;
        edges.push(crate::Edge {
            id, from, to, distance_m, speed_kph,
            road_name: if road_name.is_empty() { None } else { Some(road_name) },
        });
    }
    let mut graph = crate::RoadGraph::new(nodes, edges)?;
    let mut extension = [0_u8; 8];
    match reader.read_exact(&mut extension) {
        Ok(()) => {
            if &extension != b"BAKERTN1" { return Err("unknown routing graph extension".into()); }
            let count = read_u64(&mut reader)?;
            if count > edge_count.saturating_mul(32) { return Err("unreasonable turn-restriction count".into()); }
            let mut only: HashMap<u64, Vec<u64>> = HashMap::new();
            for _ in 0..count {
                let from = read_u64(&mut reader)?;
                let to = read_u64(&mut reader)?;
                let mut flags = [0_u8; 8]; reader.read_exact(&mut flags)?;
                if flags[0] != 0 { only.entry(from).or_default().push(to); }
                else { graph.prohibit_turn(from, to)?; }
            }
            for (from, mut allowed) in only {
                allowed.sort_unstable(); allowed.dedup();
                graph.require_only_turn(from, &allowed)?;
            }
            let mut extra = [0_u8; 1];
            if reader.read(&mut extra)? != 0 { return Err("unexpected data after turn restrictions".into()); }
        }
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {}
        Err(e) => return Err(e.into()),
    }
    Ok(graph)
}

fn read_u32<R: Read>(reader: &mut R) -> std::io::Result<u32> {
    let mut bytes = [0_u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}
fn read_u64<R: Read>(reader: &mut R) -> std::io::Result<u64> {
    let mut bytes = [0_u8; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
fn read_f64<R: Read>(reader: &mut R) -> std::io::Result<f64> {
    let mut bytes = [0_u8; 8];
    reader.read_exact(&mut bytes)?;
    Ok(f64::from_le_bytes(bytes))
}

pub fn import_osm_pbf(input: &Path, output: &Path) -> Result<ImportStats, Box<dyn Error>> {
    let mut stats = ImportStats::default();
    let mut required_nodes = HashSet::<i64>::new();
    let mut road_node_ids = HashSet::<i64>::new();
    let mut roads = Vec::<RoadWay>::new();
    let mut barriers = Vec::<Vec<i64>>::new();
    let mut restrictions = Vec::<TurnRestriction>::new();

    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_ways() {
        let way = item?;
        stats.source_ways += 1;
        if let Some(road) = parse_road_way(&way) {
            required_nodes.extend(road.node_ids.iter().copied());
            road_node_ids.extend(road.node_ids.iter().copied());
            roads.push(road);
        } else if is_physical_barrier(&way) && way.nodes.len() >= 2 {
            let ids: Vec<i64> = way.nodes.iter().map(|n| n.0).collect();
            required_nodes.extend(ids.iter().copied());
            barriers.push(ids);
        }
    }

    // OSM via-node restrictions. Via-way relations are intentionally not
    // guessed or converted into a weaker node restriction.
    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_relations() {
        let rel = item?;
        if rel.tags.get("type").map(|v| v.as_str()) != Some("restriction") { continue; }
        let restriction = rel.tags.get("restriction:motorcar")
            .or_else(|| rel.tags.get("restriction:motor_vehicle"))
            .or_else(|| rel.tags.get("restriction:vehicle"))
            .or_else(|| rel.tags.get("restriction"));
        let Some(value) = restriction.map(|v| v.as_str()) else { continue; };
        if !value.starts_with("no_") && !value.starts_with("only_") { continue; }
        if rel.tags.get("except").is_some_and(|v| v.as_str().split(';')
            .any(|x| matches!(x.trim(), "motorcar" | "motor_vehicle" | "vehicle"))) { continue; }
        let from = rel.refs.iter().find(|r| r.role == "from")
            .and_then(|r| r.member.way()).map(|v| v.0);
        let to = rel.refs.iter().find(|r| r.role == "to")
            .and_then(|r| r.member.way()).map(|v| v.0);
        let via: Vec<i64> = rel.refs.iter().filter(|r| r.role == "via")
            .filter_map(|r| match r.member { OsmId::Node(n) => Some(n.0), _ => None }).collect();
        if let (Some(from_way), Some(to_way), [via_node]) = (from, to, via.as_slice()) {
            restrictions.push(TurnRestriction { from_way, via_node: *via_node, to_way, only: value.starts_with("only_") });
        }
    }

    if roads.is_empty() { return Err("PBF contains no eligible motor-vehicle roads".into()); }

    let mut coordinates = HashMap::<i64, (f64, f64)>::with_capacity(required_nodes.len());
    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_nodes() {
        let node = item?;
        if required_nodes.contains(&node.id.0) { coordinates.insert(node.id.0, (node.lat(), node.lon())); }
    }

    // Spatially index mapped physical barriers; this prevents a graph edge
    // from jumping across a median fence/wall/guard rail.
    let mut barrier_grid: HashMap<(i32, i32), Vec<BarrierSegment>> = HashMap::new();
    for ids in &barriers {
        for (segment_index, pair) in ids.windows(2).enumerate() {
            let (Some(&a), Some(&b)) = (coordinates.get(&pair[0]), coordinates.get(&pair[1])) else { continue; };
            let seg = BarrierSegment { a, b, a_is_way_end: segment_index == 0, b_is_way_end: segment_index + 2 == ids.len() };
            stats.barrier_segments += 1;
            let min_y = (a.0.min(b.0) * 100.0).floor() as i32;
            let max_y = (a.0.max(b.0) * 100.0).floor() as i32;
            let min_x = (a.1.min(b.1) * 100.0).floor() as i32;
            let max_x = (a.1.max(b.1) * 100.0).floor() as i32;
            for y in min_y..=max_y { for x in min_x..=max_x {
                barrier_grid.entry((y, x)).or_default().push(seg);
            }}
        }
    }

    let graph_nodes: Vec<Node> = coordinates.iter().filter(|(id, _)| road_node_ids.contains(id)).filter_map(|(id, (latitude, longitude))|
        u64::try_from(*id).ok().map(|id| Node { id, latitude: *latitude, longitude: *longitude })
    ).collect();
    let mut writer = BufWriter::new(File::create(output)?);
    writer.write_all(MAGIC)?;
    write_u32(&mut writer, FORMAT_VERSION)?;
    write_u64(&mut writer, graph_nodes.len() as u64)?;
    write_u64(&mut writer, 0)?;
    for node in &graph_nodes {
        write_u64(&mut writer, node.id)?;
        write_f64(&mut writer, node.latitude)?;
        write_f64(&mut writer, node.longitude)?;
    }

    let mut next_edge_id = 1_u64;
    let mut edge_count = 0_u64;
    let needed_incoming: HashSet<(i64, i64)> = restrictions.iter().map(|r| (r.from_way, r.via_node)).collect();
    let needed_outgoing: HashSet<(i64, i64)> = restrictions.iter().map(|r| (r.to_way, r.via_node)).collect();
    let mut incoming: HashMap<(i64, i64), Vec<u64>> = HashMap::new();
    let mut outgoing: HashMap<(i64, i64), Vec<u64>> = HashMap::new();
    for road in &roads {
        for pair in road.node_ids.windows(2) {
            let (Some(&a), Some(&b)) = (coordinates.get(&pair[0]), coordinates.get(&pair[1])) else {
                stats.skipped_segments += 1; continue;
            };
            let (Ok(from), Ok(to)) = (u64::try_from(pair[0]), u64::try_from(pair[1])) else {
                stats.skipped_segments += 1; continue;
            };
            let distance_m = haversine_m(a.0, a.1, b.0, b.1).max(1);
            let blocked = !road.separated_level && crosses_barrier(a, b, &barrier_grid);
            if blocked { stats.blocked_barrier_edges += 1; continue; }
            let mut add_edge = |source_osm: i64, target_osm: i64, source: u64, target: u64| -> Result<(), Box<dyn Error>> {
                let id = next_edge_id;
                write_edge(&mut writer, EdgeRecord { id, from: source, to: target, distance_m, speed_kph: road.speed_kph }, &road.name)?;
                next_edge_id += 1;
                edge_count += 1;
                if needed_outgoing.contains(&(road.id as i64, source_osm)) {
                    outgoing.entry((road.id as i64, source_osm)).or_default().push(id);
                }
                if needed_incoming.contains(&(road.id as i64, target_osm)) {
                    incoming.entry((road.id as i64, target_osm)).or_default().push(id);
                }
                Ok(())
            };
            if road.direction != Direction::Reverse { add_edge(pair[0], pair[1], from, to)?; }
            if road.direction != Direction::Forward { add_edge(pair[1], pair[0], to, from)?; }
        }
    }

    let mut restriction_records: Vec<RestrictionRecord> = Vec::new();
    for r in &restrictions {
        let from_edges = incoming.get(&(r.from_way, r.via_node)).cloned().unwrap_or_default();
        let to_edges = outgoing.get(&(r.to_way, r.via_node)).cloned().unwrap_or_default();
        for from in &from_edges { for to in &to_edges { restriction_records.push((*from, *to, r.only)); } }
    }
    restriction_records.sort_unstable();
    restriction_records.dedup();

    writer.flush()?;
    let mut file = writer.into_inner()?;
    file.seek(SeekFrom::Start(20))?;
    file.write_all(&edge_count.to_le_bytes())?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(b"BAKERTN1")?;
    write_u64(&mut file, restriction_records.len() as u64)?;
    for (from, to, only) in &restriction_records {
        write_u64(&mut file, *from)?;
        write_u64(&mut file, *to)?;
        file.write_all(&[u8::from(*only), 0, 0, 0, 0, 0, 0, 0])?;
    }
    file.flush()?;

    stats.road_ways = roads.len() as u64;
    stats.graph_nodes = graph_nodes.len() as u64;
    stats.directed_edges = edge_count;
    stats.turn_restrictions = restriction_records.len() as u64;
    Ok(stats)
}

fn is_physical_barrier(way: &Way) -> bool {
    matches!(way.tags.get("barrier").map(|v| v.as_str()),
        Some("fence" | "wall" | "guard_rail" | "jersey_barrier" | "median_strip" | "median" | "concrete" | "chain" | "block" | "retaining_wall"))
}

fn crosses_barrier(a: (f64, f64), b: (f64, f64), grid: &HashMap<(i32, i32), Vec<BarrierSegment>>) -> bool {
    let min_y = (a.0.min(b.0) * 100.0).floor() as i32;
    let max_y = (a.0.max(b.0) * 100.0).floor() as i32;
    let min_x = (a.1.min(b.1) * 100.0).floor() as i32;
    let max_x = (a.1.max(b.1) * 100.0).floor() as i32;
    for y in min_y..=max_y { for x in min_x..=max_x {
        if let Some(segments) = grid.get(&(y, x)) {
            for s in segments {
                if let Some((_t, u)) = intersection_parameters(a, b, s.a, s.b) {
                    let continuous_barrier_at_hit = if u <= 0.015 { !s.a_is_way_end }
                        else if u >= 0.985 { !s.b_is_way_end } else { true };
                    if continuous_barrier_at_hit { return true; }
                }
            }
        }
    }}
    false
}

fn intersection_parameters(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> Option<(f64, f64)> {
    let lat0 = ((a.0 + b.0 + c.0 + d.0) * 0.25).to_radians();
    let sx = 111_320.0 * lat0.cos();
    let sy = 110_540.0;
    let (ax, ay, bx, by) = (a.1*sx, a.0*sy, b.1*sx, b.0*sy);
    let (cx, cy, dx, dy) = (c.1*sx, c.0*sy, d.1*sx, d.0*sy);
    let (rx, ry, qx, qy) = (bx-ax, by-ay, dx-cx, dy-cy);
    let denom = rx*qy - ry*qx;
    if denom.abs() < 1e-8 { return None; }
    let (px, py) = (cx-ax, cy-ay);
    let t = (px*qy - py*qx) / denom;
    let u = (px*ry - py*rx) / denom;
    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) { Some((t,u)) } else { None }
}

fn parse_road_way(way: &Way) -> Option<RoadWay> {
    let highway = way.tags.get("highway")?.as_str();
    if !is_routable_highway(highway) || way.nodes.len() < 2 {
        return None;
    }

    if is_restricted(&way.tags, "access")
        || is_restricted(&way.tags, "vehicle")
        || is_restricted(&way.tags, "motor_vehicle")
        || is_restricted(&way.tags, "motorcar")
        || way.tags.get("area").is_some_and(|value| value == "yes")
    {
        return None;
    }

    let direction = match way.tags.get("oneway").map(|value| value.as_str()) {
        Some("-1") => Direction::Reverse,
        Some("yes" | "1" | "true") => Direction::Forward,
        Some("no" | "0" | "false") => Direction::Both,
        _ if way.tags.get("junction").is_some_and(|value| value == "roundabout" || value == "circular") => Direction::Forward,
        _ => Direction::Both,
    };

    // An explicit, parseable OSM maxspeed takes precedence over class defaults.
    let speed_kph = way.tags.get("maxspeed")
        .and_then(|value| parse_speed_kph(value))
        .unwrap_or_else(|| default_speed_kph(highway));

    Some(RoadWay {
        id: u64::try_from(way.id.0).ok()?,
        node_ids: way.nodes.iter().map(|node| node.0).collect(),
        name: way.tags.get("name").map(|value| value.to_string()).unwrap_or_default(),
        speed_kph: speed_kph.clamp(5, 200),
        direction,
        separated_level: way.tags.get("bridge").is_some_and(|v| v.as_str() != "no")
            || way.tags.get("tunnel").is_some_and(|v| v.as_str() != "no")
            || way.tags.get("layer").is_some_and(|v| v.as_str() != "0"),
    })
}

fn is_restricted(tags: &osmpbfreader::Tags, key: &str) -> bool {
    matches!(tags.get(key).map(|value| value.as_str()), Some("no" | "private"))
}

fn is_routable_highway(value: &str) -> bool {
    matches!(value,
        "motorway" | "motorway_link" |
        "trunk" | "trunk_link" |
        "primary" | "primary_link" |
        "secondary" | "secondary_link" |
        "tertiary" | "tertiary_link" |
        "unclassified" | "residential" | "living_street" |
        "service" | "track" | "road"
    )
}

fn parse_speed_kph(value: &str) -> Option<u16> {
    let value = value.trim().to_ascii_lowercase();
    let number = value.split_whitespace().next()?.parse::<f64>().ok()?;
    if !number.is_finite() || number <= 0.0 {
        return None;
    }
    let kph = if value.contains("mph") { number * 1.609_344 } else { number };
    Some(kph.round().clamp(5.0, 200.0) as u16)
}

fn default_speed_kph(highway: &str) -> u16 {
    match highway {
        "motorway" => 110,
        "trunk" | "trunk_link" |
        "primary" | "primary_link" |
        "secondary" | "secondary_link" => 60,
        "motorway_link" => 50,
        "tertiary" | "tertiary_link" => 50,
        "living_street" => 10,
        "service" | "track" => 20,
        "road" => 30,
        _ => 40,
    }
}

fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> u64 {
    let radius_m = 6_371_000.0_f64;
    let lat1 = lat1.to_radians();
    let lat2 = lat2.to_radians();
    let d_lat = (lat2 - lat1) / 2.0;
    let d_lon = (lon2 - lon1).to_radians() / 2.0;
    let a = d_lat.sin().powi(2) + lat1.cos() * lat2.cos() * d_lon.sin().powi(2);
    (2.0 * radius_m * a.sqrt().asin()).round() as u64
}

fn write_edge<W: Write>(writer: &mut W, edge: EdgeRecord, name: &str) -> std::io::Result<()> {
    write_u64(writer, edge.id)?;
    write_u64(writer, edge.from)?;
    write_u64(writer, edge.to)?;
    write_u64(writer, edge.distance_m)?;
    writer.write_all(&edge.speed_kph.to_le_bytes())?;
    let bytes = name.as_bytes();
    let length = bytes.len().min(u16::MAX as usize) as u16;
    writer.write_all(&length.to_le_bytes())?;
    writer.write_all(&bytes[..length as usize])?;
    Ok(())
}

fn write_u32<W: Write>(writer: &mut W, value: u32) -> std::io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}
fn write_u64<W: Write>(writer: &mut W, value: u64) -> std::io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}
fn write_f64<W: Write>(writer: &mut W, value: f64) -> std::io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_saved_graph_and_calculates_route() {
        let path = std::env::temp_dir().join(format!("bake-router-{}.brg", std::process::id()));
        {
            let mut file = File::create(&path).unwrap();
            file.write_all(MAGIC).unwrap();
            write_u32(&mut file, FORMAT_VERSION).unwrap();
            write_u64(&mut file, 2).unwrap();
            write_u64(&mut file, 1).unwrap();
            write_u64(&mut file, 1).unwrap();
            write_f64(&mut file, 0.0).unwrap();
            write_f64(&mut file, 0.0).unwrap();
            write_u64(&mut file, 2).unwrap();
            write_f64(&mut file, 0.0).unwrap();
            write_f64(&mut file, 0.01).unwrap();
            write_edge(&mut file, EdgeRecord {
                id: 1, from: 1, to: 2, distance_m: 1_112, speed_kph: 40,
            }, "").unwrap();
        }
        let graph = load_graph(&path).unwrap();
        let route = graph.route(1, 2, crate::RouteMode::Shortest).unwrap();
        assert_eq!(route.distance_m, 1_112);
        assert_eq!(graph.nearest_node(0.0, 0.001).unwrap().0, 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_invalid_graph_signature() {
        let path = std::env::temp_dir().join(format!("bake-router-invalid-{}.brg", std::process::id()));
        std::fs::write(&path, b"NOTAROUT").unwrap();
        assert!(load_graph(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn excludes_pedestrian_roads() {
        assert!(!is_routable_highway("footway"));
        assert!(!is_routable_highway("cycleway"));
        assert!(!is_routable_highway("steps"));
    }

    #[test]
    fn accepts_motor_vehicle_roads() {
        assert!(is_routable_highway("residential"));
        assert!(is_routable_highway("primary"));
        assert!(is_routable_highway("service"));
    }

    #[test]
    fn parses_speed_units() {
        assert_eq!(parse_speed_kph("50"), Some(50));
        assert_eq!(parse_speed_kph("30 mph"), Some(48));
        assert_eq!(parse_speed_kph("signals"), None);
    }

    #[test]
    fn applies_default_speed_by_road_class() {
        assert_eq!(default_speed_kph("motorway"), 110);
        for highway in ["trunk", "trunk_link", "primary", "primary_link", "secondary", "secondary_link"] {
            assert_eq!(default_speed_kph(highway), 60, "{highway}");
        }
        assert_eq!(default_speed_kph("motorway_link"), 50);
        assert_eq!(default_speed_kph("tertiary"), 50);
        assert_eq!(default_speed_kph("residential"), 40);
        assert_eq!(parse_speed_kph("40"), Some(40));
        assert_eq!(parse_speed_kph("60"), Some(60));
        assert_eq!(parse_speed_kph("80"), Some(80));
        assert_eq!(parse_speed_kph("90"), Some(90));
        assert_eq!(parse_speed_kph("110"), Some(110));
    }
    #[test]
    fn road_edge_crossing_mapped_median_barrier_is_blocked() {
        let segment = BarrierSegment {
            a: (0.0, 0.005), b: (0.0, 0.015),
            a_is_way_end: true, b_is_way_end: true,
        };
        let grid = HashMap::from([((0, 0), vec![segment]), ((0, 1), vec![segment])]);
        assert!(crosses_barrier((-0.005, 0.01), (0.005, 0.01), &grid));
    }

    #[test]
    fn interior_barrier_vertex_does_not_create_a_fake_opening() {
        let first = BarrierSegment {
            a: (0.0, 0.005), b: (0.0, 0.01),
            a_is_way_end: true, b_is_way_end: false,
        };
        let second = BarrierSegment {
            a: (0.0, 0.01), b: (0.0, 0.015),
            a_is_way_end: false, b_is_way_end: true,
        };
        let grid = HashMap::from([((0, 0), vec![first, second]), ((0, 1), vec![second])]);
        assert!(crosses_barrier((-0.005, 0.01), (0.005, 0.01), &grid));
    }

    #[test]
    fn mapped_barrier_way_end_is_treated_as_a_possible_opening() {
        let segment = BarrierSegment {
            a: (0.0, 0.005), b: (0.0, 0.01),
            a_is_way_end: true, b_is_way_end: true,
        };
        let grid = HashMap::from([((0, 1), vec![segment])]);
        assert!(!crosses_barrier((-0.005, 0.01), (0.005, 0.01), &grid));
    }

    #[test]
    fn loads_and_enforces_serialized_turn_restrictions() {
        let path = std::env::temp_dir().join(format!("bake-router-turns-{}.brg", std::process::id()));
        {
            let mut file = File::create(&path).unwrap();
            file.write_all(MAGIC).unwrap();
            write_u32(&mut file, FORMAT_VERSION).unwrap();
            write_u64(&mut file, 4).unwrap();
            write_u64(&mut file, 4).unwrap();
            for (id, lat, lon) in [(1,0.0,0.0),(2,0.0,0.01),(3,0.01,0.01),(4,0.0,0.02)] {
                write_u64(&mut file, id).unwrap();
                write_f64(&mut file, lat).unwrap();
                write_f64(&mut file, lon).unwrap();
            }
            for edge in [
                EdgeRecord { id:10, from:1, to:2, distance_m:100, speed_kph:40 },
                EdgeRecord { id:11, from:2, to:4, distance_m:100, speed_kph:40 },
                EdgeRecord { id:12, from:2, to:3, distance_m:200, speed_kph:40 },
                EdgeRecord { id:13, from:3, to:4, distance_m:200, speed_kph:40 },
            ] { write_edge(&mut file, edge, "").unwrap(); }
            file.write_all(b"BAKERTN1").unwrap();
            write_u64(&mut file, 1).unwrap();
            write_u64(&mut file, 10).unwrap();
            write_u64(&mut file, 11).unwrap();
            file.write_all(&[0,0,0,0,0,0,0,0]).unwrap();
        }
        let graph = load_graph(&path).unwrap();
        let route = graph.route(1, 4, crate::RouteMode::Shortest).unwrap();
        assert_eq!(route.edge_ids, vec![10, 12, 13]);
        std::fs::remove_file(path).unwrap();
    }

}
