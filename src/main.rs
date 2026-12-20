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
    let start_candidates = graph.nearest_nodes(from_lat, from_lon, 8);
    let destination_candidates = graph.nearest_nodes(to_lat, to_lon, 8);
    if start_candidates.is_empty() || destination_candidates.is_empty() {
        return Err("no road nodes or invalid coordinates".into());
    }

    // Try nearby alternatives in snap-distance order. The closest geometric node
    // can belong to an isolated service road, while a nearby connected road is usable.
    let mut selected = None;
    let mut last_error = None;
    'candidates: for (from_node, from_snap_m) in &start_candidates {
        for (to_node, to_snap_m) in &destination_candidates {
            match graph.route(*from_node, *to_node, mode) {
                Ok(route) => {
                    selected = Some((*from_node, *from_snap_m, *to_node, *to_snap_m, route));
                    break 'candidates;
                }
                Err(error) => last_error = Some(error),
            }
        }
    }
    let (from_node, from_snap_m, to_node, to_snap_m, route) =
        selected.ok_or_else(|| last_error.map(|error| error.to_string())
            .unwrap_or_else(|| "no connected road candidates".to_string()))?;
    println!("BAKE ROUTER route calculated");
    println!("Mode: {:?}", mode);
    println!("Start snapped to node {from_node} ({from_snap_m} m)");
    println!("Destination snapped to node {to_node} ({to_snap_m} m)");
    println!("Road distance: {:.2} km", route.distance_m as f64 / 1_000.0);
    println!("Estimated road time: {} min", route.estimated_seconds / 60);
    println!("Road segments: {}", route.edge_ids.len());
    Ok(())
}
