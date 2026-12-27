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
                    println!("Resolved OSM turn restriction pairs: {}", stats.turn_restrictions);
                    println!("Physical barrier segments indexed: {}", stats.barrier_segments);
                    println!("Road edges blocked by physical barriers: {}", stats.blocked_barrier_edges);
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

    // Evaluate every nearby connected pair instead of accepting the first route.
    // This balances road-route cost against the distance from each requested point.
    let mut selected: Option<(u128, u64, u64, u64, u64, bake_router::Route)> = None;
    let mut last_error = None;
    for (from_node, from_snap_m) in &start_candidates {
        for (to_node, to_snap_m) in &destination_candidates {
            match graph.route(*from_node, *to_node, mode) {
                Ok(route) => {
                    let snap_cost = u128::from(*from_snap_m) + u128::from(*to_snap_m);
                    let route_cost = match mode {
                        bake_router::RouteMode::Shortest => u128::from(route.distance_m),
                        bake_router::RouteMode::Fastest => {
                            // Convert seconds to equivalent metres at 50 km/h for comparison.
                            u128::from(route.estimated_seconds) * 50_000 / 3_600
                        }
                    };
                    let score = snap_cost + route_cost;
                    let replace = selected.as_ref().is_none_or(|current| {
                        score < current.0
                            || (score == current.0 && snap_cost
                                < u128::from(current.1) + u128::from(current.2))
                    });
                    if replace {
                        selected = Some((
                            score, *from_snap_m, *to_snap_m, *from_node, *to_node, route,
                        ));
                    }
                }
                Err(error) => last_error = Some(error),
            }
        }
    }

    let (_, from_snap_m, to_snap_m, from_node, to_node, route) =
        selected.ok_or_else(|| last_error.map(|error| error.to_string())
            .unwrap_or_else(|| "no connected road candidates".to_string()))?;

    println!("BAKE ROUTER route calculated");
    println!("Mode: {:?}", mode);
    println!("Start snapped to node {from_node} ({from_snap_m} m)");
    println!("Destination snapped to node {to_node} ({to_snap_m} m)");
    println!("Total snap distance: {} m", from_snap_m.saturating_add(to_snap_m));
    if from_snap_m > 100 || to_snap_m > 100 {
        println!("WARNING: road snap exceeds 100 m; verify the requested point and road data");
    }
    println!("Road distance: {:.2} km", route.distance_m as f64 / 1_000.0);
    println!("Estimated road time: {} min", route.estimated_seconds / 60);
    println!("Road segments: {}", route.edge_ids.len());
    Ok(())
}
