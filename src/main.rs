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
        Some("route") if args.len() == 7 || args.len() == 8 => {
            if let Err(error) = run_route(&args) {
                eprintln!("Route calculation failed: {error}");
                std::process::exit(1);
            }
        }
        _ => {
            println!("BAKE ROUTER v{}", env!("CARGO_PKG_VERSION"));
            println!("Usage:");
            println!("  bake-router import-osm <kazakhstan.osm.pbf> <kazakhstan.brg>");
            println!("  bake-router route <kazakhstan.brg> <from_lat> <from_lon> <to_lat> <to_lon> [shortest|fastest]");
        }
    }
}

fn run_route(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let graph = bake_router::osm_import::load_graph(Path::new(&args[2]))?;
    let from_lat = args[3].parse::<f64>()?;
    let from_lon = args[4].parse::<f64>()?;
    let to_lat = args[5].parse::<f64>()?;
    let to_lon = args[6].parse::<f64>()?;
    let mode = match args.get(7).map(String::as_str).unwrap_or("fastest") {
        "shortest" => bake_router::RouteMode::Shortest,
        "fastest" => bake_router::RouteMode::Fastest,
        other => return Err(format!("unknown route mode: {other}").into()),
    };
    let (from_node, from_snap_m) = graph.nearest_node(from_lat, from_lon)
        .ok_or("no road nodes or invalid start coordinates")?;
    let (to_node, to_snap_m) = graph.nearest_node(to_lat, to_lon)
        .ok_or("no road nodes or invalid destination coordinates")?;
    let route = graph.route(from_node, to_node, mode)?;
    println!("BAKE ROUTER route calculated");
    println!("Mode: {:?}", mode);
    println!("Start snapped to node {from_node} ({from_snap_m} m)");
    println!("Destination snapped to node {to_node} ({to_snap_m} m)");
    println!("Road distance: {:.2} km", route.distance_m as f64 / 1_000.0);
    println!("Estimated road time: {} min", route.estimated_seconds / 60);
    println!("Road segments: {}", route.edge_ids.len());
    Ok(())
}
