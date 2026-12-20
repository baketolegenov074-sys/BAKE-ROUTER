# BAKE ROUTER — OSM PBF importer

## Purpose

The importer converts an OpenStreetMap PBF extract into BAKE ROUTER's own directed road-graph file. It does not call a routing engine or an online route service.

## Command

```sh
cargo run --release -- import-osm kazakhstan-latest.osm.pbf kazakhstan.brg
```

The input PBF must be a complete extract containing both ways and their referenced nodes.

## Initial import rules

- Includes motor-vehicle road classes: motorway, trunk, primary, secondary, tertiary, unclassified, residential, living_street, service, track and road, including link roads.
- Excludes pedestrian-only classes such as footway, cycleway and steps.
- Excludes ways explicitly marked as inaccessible to general motor vehicles (access, vehicle, motor_vehicle or motorcar = no/private).
- Preserves OSM node IDs and road names.
- Creates directed segments for both directions unless oneway says otherwise.
- Handles oneway=-1 and roundabout defaults.
- Reads maxspeed where it is a simple numeric value; otherwise uses a documented road-class default.
- Calculates segment length from coordinates.

## BAKE ROUTER graph file format v1

All integer values are little-endian.

| Field | Type |
|---|---|
| Magic | 8 bytes: BAKEROUT |
| Version | u32 |
| Node count | u64 |
| Directed edge count | u64 |
| Node records | repeated: id u64, latitude f64, longitude f64 |
| Edge records | repeated: id u64, from u64, to u64, distance_m u64, speed_kph u16, name_length u16, UTF-8 road name |

The importer writes the edge count into the header after streaming all segments.

## Important limitations of v1

- Turn-restriction relations are not imported yet.
- Conditional access and conditional speed rules are not imported yet.
- Complex maxspeed values (time-dependent, vehicle-specific, signals) use fallback speeds.
- This is an initial national graph export, not yet a ready-to-query production graph.
- The current importer keeps selected ways and referenced node coordinates in memory. For a national extract, run it on a machine with sufficient RAM. A disk-backed streaming builder is a later optimization.

## Data attribution

OpenStreetMap contributors: https://www.openstreetmap.org/copyright

OpenStreetMap data is available under the Open Database License (ODbL). Keep the required attribution and comply with share-alike obligations for derivative databases.
