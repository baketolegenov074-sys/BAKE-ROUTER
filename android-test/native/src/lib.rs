use bake_router::{osm_import, RoadGraph, Route, RouteMode};
use jni::objects::{JObject, JString};
use jni::sys::jstring;
use jni::JNIEnv;
use serde_json::json;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::OnceLock;

static GRAPH: OnceLock<RoadGraph> = OnceLock::new();
static COORDS: OnceLock<HashMap<u64, (f64, f64)>> = OnceLock::new();

fn read_u32<R: Read>(r: &mut R) -> std::io::Result<u32> {
    let mut b = [0; 4]; r.read_exact(&mut b)?; Ok(u32::from_le_bytes(b))
}
fn read_u64<R: Read>(r: &mut R) -> std::io::Result<u64> {
    let mut b = [0; 8]; r.read_exact(&mut b)?; Ok(u64::from_le_bytes(b))
}
fn read_f64<R: Read>(r: &mut R) -> std::io::Result<f64> {
    let mut b = [0; 8]; r.read_exact(&mut b)?; Ok(f64::from_le_bytes(b))
}

fn read_coordinates(path: &Path) -> Result<HashMap<u64, (f64, f64)>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(file);
    let mut magic = [0; 8];
    r.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if &magic != b"BAKEROUT" { return Err("Неверный формат дорожного графа".into()); }
    let version = read_u32(&mut r).map_err(|e| e.to_string())?;
    if version != 1 { return Err(format!("Неподдерживаемая версия графа: {version}")); }
    let count = read_u64(&mut r).map_err(|e| e.to_string())?;
    let _edges = read_u64(&mut r).map_err(|e| e.to_string())?;
    let mut coords = HashMap::with_capacity(count as usize);
    for _ in 0..count {
        let id = read_u64(&mut r).map_err(|e| e.to_string())?;
        let lat = read_f64(&mut r).map_err(|e| e.to_string())?;
        let lon = read_f64(&mut r).map_err(|e| e.to_string())?;
        coords.insert(id, (lat, lon));
    }
    Ok(coords)
}

fn java_string(env: &mut JNIEnv, value: String) -> jstring {
    env.new_string(value).expect("JNI string allocation").into_raw()
}

#[no_mangle]
pub extern "system" fn Java_com_bake_routertest_MainActivity_nativeLoadGraph(
    mut env: JNIEnv, _this: JObject, path: JString,
) -> jstring {
    let result = (|| -> Result<String, String> {
        if GRAPH.get().is_some() { return Ok("Дорожная сеть уже загружена".into()); }
        let path: String = env.get_string(&path).map_err(|e| e.to_string())?.into();
        let coords = read_coordinates(Path::new(&path))?;
        let graph = osm_import::load_graph(Path::new(&path)).map_err(|e| e.to_string())?;
        COORDS.set(coords).map_err(|_| "Координаты уже загружены".to_string())?;
        GRAPH.set(graph).map_err(|_| "Граф уже загружен".to_string())?;
        Ok("Дорожная сеть Шымкента загружена".into())
    })();
    java_string(&mut env, result.unwrap_or_else(|e| format!("ОШИБКА: {e}")))
}

#[no_mangle]
pub extern "system" fn Java_com_bake_routertest_MainActivity_nativeRoute(
    mut env: JNIEnv, _this: JObject,
    from_lat: f64, from_lon: f64, to_lat: f64, to_lon: f64,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let graph = GRAPH.get().ok_or("Сначала загрузите дорожный граф")?;
        let coords = COORDS.get().ok_or("Координаты графа не загружены")?;
        let starts = graph.nearest_nodes(from_lat, from_lon, 8);
        let ends = graph.nearest_nodes(to_lat, to_lon, 8);
        if starts.is_empty() || ends.is_empty() {
            return Err("Не найдена дорога рядом с выбранной точкой".into());
        }
        let mut best: Option<(u64, u64, u64, Route)> = None;
        for (start, start_snap) in &starts {
            for (end, end_snap) in &ends {
                if let Ok(route) = graph.route(*start, *end, RouteMode::Fastest) {
                    let score = route.distance_m.saturating_add(*start_snap).saturating_add(*end_snap);
                    if best.as_ref().is_none_or(|v| score < v.0) {
                        best = Some((score, *start_snap, *end_snap, route));
                    }
                }
            }
        }
        let (_, start_snap, end_snap, route) = best.ok_or("Между точками нет связанного маршрута")?;
        let points: Vec<[f64; 2]> = route.node_ids.iter()
            .filter_map(|id| coords.get(id).map(|(lat, lon)| [*lat, *lon]))
            .collect();
        if points.is_empty() { return Err("Маршрут не содержит координат".into()); }
        Ok(json!({
            "ok": true,
            "distance_m": route.distance_m,
            "seconds": route.estimated_seconds,
            "start_snap_m": start_snap,
            "end_snap_m": end_snap,
            "points": points
        }).to_string())
    })();
    java_string(&mut env, result.unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}).to_string()))
}
