use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    match args.get(1).map(String::as_str) {
        Some("import-osm") if args.len() == 4 => {
            let input = Path::new(&args[2]);
            let output = Path::new(&args[3]);
            match bake_router::osm_import::import_osm_pbf(input, output) {
                Ok(stats) => {
                    println!("BAKE ROUTER OSM import complete");
                    println!("Eligible road ways: {}", stats.road_ways);
                    println!("Graph nodes: {}", stats.graph_nodes);
                    println!("Directed road segments: {}", stats.directed_edges);
                    println!("Skipped incomplete segments: {}", stats.skipped_segments);
                    println!("Output: {}", output.display());
                }
                Err(error) => {
                    eprintln!("OSM import failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            println!("BAKE ROUTER v{}", env!("CARGO_PKG_VERSION"));
            println!("Usage:");
            println!("  bake-router import-osm <kazakhstan.osm.pbf> <kazakhstan.brg>");
        }
    }
}
