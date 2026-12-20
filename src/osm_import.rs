//! OpenStreetMap PBF import into the BAKE ROUTER road-graph file format.
//!
//! The importer is deliberately separate from routing. It reads only roads
//! usable by ordinary motor vehicles and preserves OSM node IDs and road names.

use osmpbfreader::{OsmPbfReader, Way};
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
}

#[derive(Debug, Clone, Copy)]
struct EdgeRecord {
    id: u64,
    from: u64,
    to: u64,
    distance_m: u64,
    speed_kph: u16,
}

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
    let mut trailing = [0_u8; 1];
    if reader.read(&mut trailing)? != 0 {
        return Err("routing graph contains unexpected trailing data".into());
    }
    Ok(crate::RoadGraph::new(nodes, edges)?)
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
    let mut roads = Vec::<RoadWay>::new();

    // Pass 1: collect eligible roads and the node IDs they reference.
    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_ways() {
        let way = item?;
        stats.source_ways += 1;
        if let Some(road) = parse_road_way(&way) {
            for node_id in &road.node_ids {
                required_nodes.insert(*node_id);
            }
            roads.push(road);
        }
    }

    if roads.is_empty() {
        return Err("PBF contains no eligible motor-vehicle roads".into());
    }

    // Pass 2: retain coordinates only for nodes used by eligible roads.
    let mut coordinates = HashMap::<i64, (f64, f64)>::with_capacity(required_nodes.len());
    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_nodes() {
        let node = item?;
        let id = node.id.0;
        if required_nodes.contains(&id) {
            coordinates.insert(id, (node.lat(), node.lon()));
        }
    }

    let graph_nodes: Vec<Node> = coordinates
        .iter()
        .filter_map(|(id, (latitude, longitude))| {
            u64::try_from(*id).ok().map(|id| Node { id, latitude: *latitude, longitude: *longitude })
        })
        .collect();

    let file = File::create(output)?;
    let mut writer = BufWriter::new(file);

    // File layout: magic[8], version[u32], node_count[u64], edge_count[u64],
    // node records, then directed edge records.
    writer.write_all(MAGIC)?;
    write_u32(&mut writer, FORMAT_VERSION)?;
    write_u64(&mut writer, graph_nodes.len() as u64)?;
    write_u64(&mut writer, 0)?; // Patched after edge streaming.

    for node in &graph_nodes {
        write_u64(&mut writer, node.id)?;
        write_f64(&mut writer, node.latitude)?;
        write_f64(&mut writer, node.longitude)?;
    }

    let mut next_edge_id = 1_u64;
    let mut edge_count = 0_u64;

    for road in &roads {
        for pair in road.node_ids.windows(2) {
            let Some(&(lat1, lon1)) = coordinates.get(&pair[0]) else {
                stats.skipped_segments += 1;
                continue;
            };
            let Some(&(lat2, lon2)) = coordinates.get(&pair[1]) else {
                stats.skipped_segments += 1;
                continue;
            };
            let (Ok(from), Ok(to)) = (u64::try_from(pair[0]), u64::try_from(pair[1])) else {
                stats.skipped_segments += 1;
                continue;
            };
            let distance_m = haversine_m(lat1, lon1, lat2, lon2).max(1);

            if road.direction != Direction::Reverse {
                write_edge(&mut writer, EdgeRecord {
                    id: next_edge_id, from, to, distance_m, speed_kph: road.speed_kph,
                }, &road.name)?;
                next_edge_id += 1;
                edge_count += 1;
            }
            if road.direction != Direction::Forward {
                write_edge(&mut writer, EdgeRecord {
                    id: next_edge_id, from: to, to: from, distance_m, speed_kph: road.speed_kph,
                }, &road.name)?;
                next_edge_id += 1;
                edge_count += 1;
            }
        }
    }

    writer.flush()?;
    let mut file = writer.into_inner()?;
    file.seek(SeekFrom::Start(20))?;
    file.write_all(&edge_count.to_le_bytes())?;
    file.flush()?;

    stats.road_ways = roads.len() as u64;
    stats.graph_nodes = graph_nodes.len() as u64;
    stats.directed_edges = edge_count;
    Ok(stats)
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
}
