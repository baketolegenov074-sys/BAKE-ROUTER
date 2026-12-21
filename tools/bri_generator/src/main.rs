use osmpbfreader::{OsmPbfReader, Way};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"BAKEIDX2";
const GEOMETRY_MAGIC: &[u8; 8] = b"BAKEGEO2";
const VERSION: u32 = 2;
const GEOMETRY_VERSION: u32 = 1;

#[derive(Clone)]
struct RoadWay {
    node_ids: Vec<i64>,
    name: String,
    forward_speed: u16,
    reverse_speed: u16,
    direction: Direction,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction { Both, Forward, Reverse }
#[derive(Clone, Copy)]
struct Node { id: u64, lat: f64, lon: f64 }
#[derive(Clone, Copy)]
struct Edge { from: u32, to: u32, distance: u32, speed: u16, name: u32 }
#[derive(Clone, Copy)]
struct Spatial { cell: u64, node: u32 }

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: bakeidx2-generator <kazakhstan.osm.pbf> <kazakhstan.bri>");
        std::process::exit(2);
    }
    let started = std::time::Instant::now();
    let stats = generate(Path::new(&args[1]), Path::new(&args[2]))?;
    let bytes = std::fs::metadata(&args[2])?.len();
    println!("Format: BAKEIDX2");
    println!("OSM ways scanned: {}", stats.0);
    println!("Eligible road ways: {}", stats.1);
    println!("Graph nodes (all referenced OSM way nodes): {}", stats.2);
    println!("Directed road segments: {}", stats.3);
    println!("Geometry target points: {}", stats.3);
    println!("Incoming edge index records: {}", stats.3);
    println!("Skipped segments: {}", stats.4);
    println!("Output bytes: {bytes}");
    println!("Build elapsed: {:.2}s", started.elapsed().as_secs_f64());
    Ok(())
}

fn generate(input: &Path, output: &Path) -> Result<(u64,u64,u64,u64,u64), Box<dyn Error>> {
    let mut source_ways = 0u64;
    let mut required = HashSet::<i64>::new();
    let mut roads = Vec::<RoadWay>::new();

    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_ways() {
        let way = item?;
        source_ways += 1;
        if let Some(road) = parse_way(&way) {
            required.extend(road.node_ids.iter().copied());
            roads.push(road);
        }
    }
    if roads.is_empty() { return Err("PBF contains no eligible motor-vehicle roads".into()); }

    let mut coords = HashMap::<i64,(f64,f64)>::with_capacity(required.len());
    let mut reader = OsmPbfReader::new(File::open(input)?);
    for item in reader.iter_nodes() {
        let n = item?;
        if required.contains(&n.id.0) { coords.insert(n.id.0, (n.lat(), n.lon())); }
    }

    let mut nodes: Vec<Node> = coords.iter().filter_map(|(id,(lat,lon))| {
        u64::try_from(*id).ok().map(|id| Node{id,lat:*lat,lon:*lon})
    }).collect();
    nodes.sort_unstable_by_key(|n| n.id);
    let node_index: HashMap<u64,u32> = nodes.iter().enumerate()
        .map(|(i,n)| (n.id, i as u32)).collect();

    let mut names: Vec<Vec<u8>> = vec![Vec::new()];
    let mut name_index: HashMap<Vec<u8>,u32> = HashMap::new();
    name_index.insert(Vec::new(),0);
    let mut edges = Vec::<Edge>::new();
    let mut skipped = 0u64;

    for road in &roads {
        let raw_name = road.name.as_bytes().to_vec();
        let name_id = if let Some(id) = name_index.get(&raw_name) { *id } else {
            let id = u32::try_from(names.len())?;
            name_index.insert(raw_name.clone(),id);
            names.push(raw_name);
            id
        };
        for pair in road.node_ids.windows(2) {
            let (Some(&(a_lat,a_lon)),Some(&(b_lat,b_lon)))=(coords.get(&pair[0]),coords.get(&pair[1])) else {
                skipped += 1; continue;
            };
            let (Some(&a),Some(&b))=(u64::try_from(pair[0]).ok().and_then(|id|node_index.get(&id)),u64::try_from(pair[1]).ok().and_then(|id|node_index.get(&id))) else {
                skipped += 1; continue;
            };
            let distance = haversine(a_lat,a_lon,b_lat,b_lon).max(1).min(u32::MAX as u64) as u32;
            if road.direction != Direction::Reverse && road.forward_speed > 0 {
                edges.push(Edge{from:a,to:b,distance,speed:road.forward_speed,name:name_id});
            }
            if road.direction != Direction::Forward && road.reverse_speed > 0 {
                edges.push(Edge{from:b,to:a,distance,speed:road.reverse_speed,name:name_id});
            }
        }
    }
    if edges.is_empty() { return Err("No routable directed edges were generated".into()); }
    edges.sort_unstable_by_key(|e| e.from);

    let mut first = vec![0u64;nodes.len()];
    let mut counts = vec![0u32;nodes.len()];
    for (i,e) in edges.iter().enumerate() {
        if counts[e.from as usize] == 0 { first[e.from as usize] = i as u64; }
        counts[e.from as usize] = counts[e.from as usize].checked_add(1).ok_or("too many outgoing edges")?;
    }
    let mut spatial: Vec<Spatial> = nodes.iter().enumerate()
        .map(|(i,n)| Spatial{cell:cell_key(n.lat,n.lon),node:i as u32}).collect();
    spatial.sort_unstable_by_key(|s|s.cell);

    let mut w=BufWriter::new(File::create(output)?);
    w.write_all(MAGIC)?; put_u32(&mut w,VERSION)?;
    put_u64(&mut w,nodes.len() as u64)?; put_u64(&mut w,edges.len() as u64)?;
    put_u32(&mut w,names.len() as u32)?; put_u64(&mut w,spatial.len() as u64)?;

    for (i,n) in nodes.iter().enumerate() {
        put_u64(&mut w,n.id)?; w.write_all(&n.lat.to_le_bytes())?; w.write_all(&n.lon.to_le_bytes())?;
        put_u64(&mut w,first[i])?; put_u32(&mut w,counts[i])?; put_u32(&mut w,0)?;
    }
    for e in &edges {
        put_u32(&mut w,e.to)?; put_u32(&mut w,e.distance)?; put_u16(&mut w,e.speed)?;
        put_u32(&mut w,e.name)?; put_u16(&mut w,0)?;
    }
    for name in &names {
        let len=name.len().min(u16::MAX as usize);
        put_u16(&mut w,len as u16)?; w.write_all(&name[..len])?;
    }
    for s in &spatial { put_u64(&mut w,s.cell)?; put_u32(&mut w,s.node)?; put_u32(&mut w,0)?; }

    // Each graph edge is one consecutive OSM way-node segment. Its destination
    // node is the geometry point for that directed segment. Following these
    // points in route order reproduces every original OSM way bend without
    // storing duplicate latitude/longitude pairs.
    w.write_all(GEOMETRY_MAGIC)?; put_u32(&mut w,GEOMETRY_VERSION)?;
    put_u64(&mut w,edges.len() as u64)?;
    for e in &edges { put_u32(&mut w,e.to)?; }

    // BAKEINC2 stores an O(1) per-node range into a compact incoming-edge list.
    // Every record contains the directed edge index and its source node. The
    // edge itself remains directed, so one-way restrictions are never inverted.
    let mut incoming: Vec<(u32,u32,u32)> = edges.iter().enumerate()
        .map(|(edge_index,e)|(e.to,edge_index as u32,e.from)).collect();
    incoming.sort_unstable_by_key(|item| item.0);
    let mut incoming_first = vec![0u64;nodes.len()];
    let mut incoming_counts = vec![0u32;nodes.len()];
    for (position,(target,_,_)) in incoming.iter().enumerate() {
        if incoming_counts[*target as usize] == 0 {
            incoming_first[*target as usize] = position as u64;
        }
        incoming_counts[*target as usize] = incoming_counts[*target as usize]
            .checked_add(1).ok_or("too many incoming edges")?;
    }
    w.write_all(b"BAKEINC2")?;
    put_u32(&mut w,1)?;
    put_u64(&mut w,nodes.len() as u64)?;
    put_u64(&mut w,edges.len() as u64)?;
    for i in 0..nodes.len() {
        put_u64(&mut w,incoming_first[i])?;
        put_u32(&mut w,incoming_counts[i])?;
        put_u32(&mut w,0)?;
    }
    for (_,edge_index,from_node) in &incoming {
        put_u32(&mut w,*edge_index)?;
        put_u32(&mut w,*from_node)?;
    }
    w.flush()?;
    Ok((source_ways,roads.len() as u64,nodes.len() as u64,edges.len() as u64,skipped))
}

fn parse_way(way:&Way)->Option<RoadWay>{
    let highway=way.tags.get("highway")?.as_str();
    if !routable(highway)||way.nodes.len()<2{return None;}
    for key in ["access","vehicle","motor_vehicle","motorcar"] {
        if restricted(way,key) { return None; }
    }
    if way.tags.get("area").is_some_and(|v|v=="yes"){return None;}
    let oneway=way.tags.get("oneway:motorcar").or_else(||way.tags.get("oneway")).map(|v|v.as_str());
    let direction=match oneway {
        Some("-1")=>Direction::Reverse,
        Some("yes"|"1"|"true")=>Direction::Forward,
        Some("no"|"0"|"false")=>Direction::Both,
        _ if way.tags.get("junction").is_some_and(|v|v=="roundabout"||v=="circular")=>Direction::Forward,
        _=>Direction::Both
    };
    let base=way.tags.get("maxspeed:motorcar").or_else(||way.tags.get("maxspeed"))
        .and_then(|v|parse_speed(v.as_str())).unwrap_or_else(||default_speed(highway));
    let forward=way.tags.get("maxspeed:forward").and_then(|v|parse_speed(v.as_str())).unwrap_or(base);
    let reverse=way.tags.get("maxspeed:backward").and_then(|v|parse_speed(v.as_str())).unwrap_or(base);
    Some(RoadWay{
        node_ids:way.nodes.iter().map(|n|n.0).collect(),
        name:way.tags.get("name").or_else(||way.tags.get("ref")).map(|v|v.to_string()).unwrap_or_default(),
        forward_speed:forward,reverse_speed:reverse,direction
    })
}
fn restricted(way:&Way,key:&str)->bool{
    matches!(way.tags.get(key).map(|v|v.as_str()),Some("no"|"private"))
}
fn routable(h:&str)->bool{
    matches!(h,"motorway"|"motorway_link"|"trunk"|"trunk_link"|"primary"|"primary_link"|
        "secondary"|"secondary_link"|"tertiary"|"tertiary_link"|"unclassified"|
        "residential"|"living_street"|"service"|"track"|"road")
}
fn parse_speed(s:&str)->Option<u16>{
    let v=s.trim().to_ascii_lowercase();
    let token=v.split_whitespace().next()?;
    let n=token.parse::<f64>().ok()?;
    if !n.is_finite()||n<=0.0{return None;}
    let kph=if v.contains("mph"){n*1.609344}else{n};
    Some(kph.round().clamp(1.0,200.0) as u16)
}
fn default_speed(h:&str)->u16{
    match h{
        "motorway"=>110,"trunk"=>90,"primary"=>80,"secondary"=>60,
        "motorway_link"|"trunk_link"|"primary_link"|"secondary_link"|"tertiary"|"tertiary_link"=>50,
        "living_street"=>10,"service"|"track"=>20,"road"=>30,_=>40
    }
}
fn haversine(a:f64,b:f64,c:f64,d:f64)->u64{
    let p1=a.to_radians();let p2=c.to_radians();let dp=p2-p1;let dl=(d-b).to_radians();
    let h=(dp/2.0).sin().powi(2)+p1.cos()*p2.cos()*(dl/2.0).sin().powi(2);
    (2.0*6_371_000.0*h.sqrt().asin()).round() as u64
}
fn cell_key(lat:f64,lon:f64)->u64{
    let y=((lat+90.0)*100.0).floor().clamp(0.0,18000.0) as u64;
    let x=((lon+180.0)*100.0).floor().clamp(0.0,36000.0) as u64;
    y*36001+x
}
fn put_u16<W:Write>(w:&mut W,v:u16)->std::io::Result<()>{w.write_all(&v.to_le_bytes())}
fn put_u32<W:Write>(w:&mut W,v:u32)->std::io::Result<()>{w.write_all(&v.to_le_bytes())}
fn put_u64<W:Write>(w:&mut W,v:u64)->std::io::Result<()>{w.write_all(&v.to_le_bytes())}

#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn parses_oneway_and_speeds(){
        assert_eq!(parse_speed("30 mph"),Some(48));
        assert_eq!(parse_speed("50"),Some(50));
        assert_eq!(parse_speed("signals"),None);
        assert_eq!(default_speed("motorway"),110);
    }
    #[test] fn geographic_index_is_stable(){
        assert_eq!(cell_key(0.0,0.0),9000*36001+18000);
    }
}
