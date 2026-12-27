//! Convert the large BAKE ROUTER v1 graph into a compact, indexed mobile format.
//! The output uses sorted node IDs, CSR adjacency, interned road names and a
//! geographic cell index. No third-party crates are required.

use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

const INPUT_MAGIC: &[u8; 8] = b"BAKEROUT";
const OUTPUT_MAGIC: &[u8; 8] = b"BAKEIDX1";
const INPUT_VERSION: u32 = 1;
const OUTPUT_VERSION: u32 = 1;

#[derive(Clone, Copy)]
struct NodeRec {
    id: u64,
    lat: f64,
    lon: f64,
}
#[derive(Clone, Copy)]
struct EdgeRec {
    id: u64,
    from: u32,
    to: u32,
    distance: u32,
    speed: u16,
    name: u32,
}
#[derive(Clone, Copy)]
struct SpatialRec {
    cell: u64,
    node: u32,
}

fn read_u16<R: Read>(r: &mut R) -> io::Result<u16> {
    let mut b = [0; 2]; r.read_exact(&mut b)?; Ok(u16::from_le_bytes(b))
}
fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0; 4]; r.read_exact(&mut b)?; Ok(u32::from_le_bytes(b))
}
fn read_u64<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut b = [0; 8]; r.read_exact(&mut b)?; Ok(u64::from_le_bytes(b))
}
fn write_u16<W: Write>(w: &mut W, v: u16) -> io::Result<()> { w.write_all(&v.to_le_bytes()) }
fn write_u32<W: Write>(w: &mut W, v: u32) -> io::Result<()> { w.write_all(&v.to_le_bytes()) }
fn write_u64<W: Write>(w: &mut W, v: u64) -> io::Result<()> { w.write_all(&v.to_le_bytes()) }

fn cell_key(lat: f64, lon: f64) -> u64 {
    let y = ((lat + 90.0) * 100.0).floor().clamp(0.0, 18_000.0) as u64;
    let x = ((lon + 180.0) * 100.0).floor().clamp(0.0, 36_000.0) as u64;
    y * 36_001 + x
}

fn convert(input: &Path, output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::open(input)?;
    let mut r = BufReader::new(file);
    let mut magic = [0; 8]; r.read_exact(&mut magic)?;
    if &magic != INPUT_MAGIC { return Err("not a BAKE ROUTER .brg file".into()); }
    let version = read_u32(&mut r)?;
    if version != INPUT_VERSION { return Err(format!("unsupported input version {version}").into()); }
    let node_count = read_u64(&mut r)?;
    let edge_count = read_u64(&mut r)?;
    if node_count > u32::MAX as u64 || edge_count > u32::MAX as u64 {
        return Err("graph exceeds compact format index limits".into());
    }

    eprintln!("Reading {node_count} nodes...");
    let mut nodes = Vec::with_capacity(node_count as usize);
    for _ in 0..node_count {
        let id = read_u64(&mut r)?;
        let lat = f64::from_le_bytes(read_u64(&mut r)?.to_le_bytes());
        let lon = f64::from_le_bytes(read_u64(&mut r)?.to_le_bytes());
        if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(format!("invalid coordinates for node {id}").into());
        }
        nodes.push(NodeRec { id, lat, lon });
    }
    nodes.sort_unstable_by_key(|n| n.id);
    for pair in nodes.windows(2) {
        if pair[0].id == pair[1].id { return Err(format!("duplicate node id {}", pair[0].id).into()); }
    }

    eprintln!("Building node lookup...");
    let node_index: HashMap<u64, u32> = nodes.iter().enumerate()
        .map(|(i, n)| (n.id, i as u32)).collect();

    let mut names: Vec<Vec<u8>> = vec![Vec::new()];
    let mut name_index: HashMap<Vec<u8>, u32> = HashMap::new();
    name_index.insert(Vec::new(), 0);
    let mut edges = Vec::with_capacity(edge_count as usize);
    eprintln!("Reading {edge_count} directed road segments...");
    for edge_no in 0..edge_count {
        let id = read_u64(&mut r)?;
        let from_id = read_u64(&mut r)?;
        let to_id = read_u64(&mut r)?;
        let distance = read_u64(&mut r)?.min(u32::MAX as u64) as u32;
        let speed = read_u16(&mut r)?;
        let name_len = read_u16(&mut r)? as usize;
        let mut name = vec![0; name_len];
        r.read_exact(&mut name)?;
        let from = *node_index.get(&from_id).ok_or_else(|| format!("edge {edge_no} references missing from-node {from_id}"))?;
        let to = *node_index.get(&to_id).ok_or_else(|| format!("edge {edge_no} references missing to-node {to_id}"))?;
        let name_id = if let Some(id) = name_index.get(name.as_slice()) {
            *id
        } else {
            let id = u32::try_from(names.len())?;
            name_index.insert(name.clone(), id);
            names.push(name);
            id
        };
        edges.push(EdgeRec { id, from, to, distance, speed, name: name_id });
    }

    let mut restriction_pairs: Vec<(u64, u64, bool)> = Vec::new();
    let mut trailer_magic = [0_u8; 8];
    match r.read_exact(&mut trailer_magic) {
        Ok(()) => {
            if &trailer_magic != b"BAKERTN1" { return Err("unknown trailing BRG extension".into()); }
            let count = read_u64(&mut r)?;
            if count > edge_count.saturating_mul(32) { return Err("unreasonable turn-restriction count".into()); }
            restriction_pairs.reserve(count as usize);
            for _ in 0..count {
                let from = read_u64(&mut r)?;
                let to = read_u64(&mut r)?;
                let mut flags = [0_u8; 8]; r.read_exact(&mut flags)?;
                restriction_pairs.push((from, to, flags[0] != 0));
            }
            let mut extra = [0_u8; 1];
            if r.read(&mut extra)? != 0 { return Err("unexpected data after BRG restrictions".into()); }
        }
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {}
        Err(e) => return Err(e.into()),
    }

    eprintln!("Sorting adjacency and building geographic index...");
    edges.sort_unstable_by_key(|e| e.from);
    let edge_index_by_id: HashMap<u64, u32> = edges.iter().enumerate().map(|(i,e)| (e.id, i as u32)).collect();
    let compact_restrictions: Vec<(u32,u32,bool)> = restriction_pairs.iter().filter_map(|(a,b,k)| Some((*edge_index_by_id.get(a)?, *edge_index_by_id.get(b)?, *k))).collect();
    let mut first = vec![0_u64; nodes.len()];
    let mut counts = vec![0_u32; nodes.len()];
    for (i, edge) in edges.iter().enumerate() {
        if counts[edge.from as usize] == 0 { first[edge.from as usize] = i as u64; }
        counts[edge.from as usize] = counts[edge.from as usize].checked_add(1).ok_or("too many outgoing edges")?;
    }
    let mut spatial: Vec<SpatialRec> = nodes.iter().enumerate()
        .map(|(i, n)| SpatialRec { cell: cell_key(n.lat, n.lon), node: i as u32 }).collect();
    spatial.sort_unstable_by_key(|s| s.cell);

    let mut w = BufWriter::new(File::create(output)?);
    // Header: magic, version, node count, edge count, name count, spatial count.
    w.write_all(OUTPUT_MAGIC)?;
    write_u32(&mut w, OUTPUT_VERSION)?;
    write_u64(&mut w, nodes.len() as u64)?;
    write_u64(&mut w, edges.len() as u64)?;
    write_u32(&mut w, names.len() as u32)?;
    write_u64(&mut w, spatial.len() as u64)?;

    // Fixed 40-byte node records.
    for (i, n) in nodes.iter().enumerate() {
        write_u64(&mut w, n.id)?;
        w.write_all(&n.lat.to_le_bytes())?;
        w.write_all(&n.lon.to_le_bytes())?;
        write_u64(&mut w, first[i])?;
        write_u32(&mut w, counts[i])?;
        write_u32(&mut w, 0)?;
    }
    // Fixed 16-byte directed edge records; source is implied by the node's CSR range.
    for e in &edges {
        write_u32(&mut w, e.to)?;
        write_u32(&mut w, e.distance)?;
        write_u16(&mut w, e.speed)?;
        write_u32(&mut w, e.name)?;
        write_u16(&mut w, 0)?;
    }
    for name in &names {
        let len = u16::try_from(name.len()).unwrap_or(u16::MAX);
        write_u16(&mut w, len)?;
        w.write_all(&name[..len as usize])?;
    }
    // Sorted (cell key, node index) pairs, 16 bytes each.
    for s in &spatial {
        write_u64(&mut w, s.cell)?;
        write_u32(&mut w, s.node)?;
        write_u32(&mut w, 0)?;
    }
    // Optional BAKEIDX1 extension; the base node/edge/name/spatial layout stays unchanged.
    w.write_all(b"BAKETRN1")?;
    write_u64(&mut w, compact_restrictions.len() as u64)?;
    for (from, to, only) in &compact_restrictions {
        write_u32(&mut w, *from)?;
        write_u32(&mut w, *to)?;
        w.write_all(&[u8::from(*only), 0, 0, 0])?;
    }
    w.flush()?;
    eprintln!("Created {} ({} nodes, {} edges, {} road names).", output.display(), nodes.len(), edges.len(), names.len());
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: bake-router-compact <input.brg> <output.bri>");
        std::process::exit(2);
    }
    if let Err(e) = convert(Path::new(&args[1]), Path::new(&args[2])) {
        eprintln!("Graph conversion failed: {e}");
        std::process::exit(1);
    }
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_conversion_remaps_turn_edges_after_csr_sort() {
        let base = std::env::temp_dir().join(format!("bake-compact-turns-{}", std::process::id()));
        let input = base.with_extension("brg");
        let output = base.with_extension("bri");
        {
            let mut w = BufWriter::new(File::create(&input).unwrap());
            w.write_all(INPUT_MAGIC).unwrap();
            write_u32(&mut w, INPUT_VERSION).unwrap();
            write_u64(&mut w, 4).unwrap();
            write_u64(&mut w, 3).unwrap();
            for (id, lat, lon) in [(1_u64,0.0_f64,0.0_f64),(2,0.0,0.01),(3,0.01,0.01),(4,0.0,0.02)] {
                write_u64(&mut w, id).unwrap();
                w.write_all(&lat.to_le_bytes()).unwrap();
                w.write_all(&lon.to_le_bytes()).unwrap();
            }
            // Deliberately write edges out of CSR order.
            for (id, from, to) in [(10_u64,2_u64,4_u64),(11,1,2),(12,2,3)] {
                write_u64(&mut w, id).unwrap();
                write_u64(&mut w, from).unwrap();
                write_u64(&mut w, to).unwrap();
                write_u64(&mut w, 100).unwrap();
                write_u16(&mut w, 40).unwrap();
                write_u16(&mut w, 0).unwrap();
            }
            w.write_all(b"BAKERTN1").unwrap();
            write_u64(&mut w, 1).unwrap();
            write_u64(&mut w, 11).unwrap();
            write_u64(&mut w, 10).unwrap();
            w.write_all(&[0,0,0,0,0,0,0,0]).unwrap();
            w.flush().unwrap();
        }
        convert(&input, &output).unwrap();
        let bytes = std::fs::read(&output).unwrap();
        let marker = bytes.windows(8).position(|w| w == b"BAKETRN1").unwrap();
        let count = u64::from_le_bytes(bytes[marker+8..marker+16].try_into().unwrap());
        let from = u32::from_le_bytes(bytes[marker+16..marker+20].try_into().unwrap());
        let to = u32::from_le_bytes(bytes[marker+20..marker+24].try_into().unwrap());
        assert_eq!(count, 1);
        assert_eq!((from, to), (0, 1));
        std::fs::remove_file(input).unwrap();
        std::fs::remove_file(output).unwrap();
    }
}

}
