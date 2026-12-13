//! Hello overlay: the smallest useful ROSM WASM plugin (ABI v1).
//!
//! It reads the data-set JSON the host writes into linear memory, reports one
//! Validator finding per `fixme` tag and draws the same objects on the map:
//! a marker per flagged node, a polyline per flagged way and a text label.
//!
//! The host calls `alloc` to reserve the input buffer, then calls `validate`
//! or `map_overlays` with `(pointer, length)`. The `i64` answer packs an output
//! buffer as `(pointer << 32) | length`. See `rust/gui/plugins/README.md` for
//! the full ABI.

use std::cell::RefCell;

use serde_json::{Value, json};

/// The guest heap. The host writes at most 1 MiB of input plus 4 KiB of
/// `get_setting` scratch, and this example resets the bump pointer after every
/// call, so 2 MiB is plenty and stays under the host's 4 MiB memory limit.
const HEAP_BYTES: usize = 2 * 1024 * 1024;

thread_local! {
    static HEAP: RefCell<Vec<u8>> = RefCell::new(vec![0; HEAP_BYTES]);
    static NEXT: RefCell<usize> = const { RefCell::new(0) };
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Packs a guest buffer as the `i64` the host reads.
fn pack(pointer: usize, length: usize) -> i64 {
    (((pointer as u32 as u64) << 32) | length as u64) as i64
}

/// Copies `text` into the output buffer and returns its packed address.
///
/// The buffer lives in a thread local, so the pointer stays valid until the
/// next answer - long enough for the host to read it after the call returns.
fn reply(text: impl Into<Vec<u8>>) -> i64 {
    OUTPUT.with(|output| {
        let mut output = output.borrow_mut();
        *output = text.into();
        pack(output.as_ptr() as usize, output.len())
    })
}

/// Resets the bump allocator; called at the end of every hook.
///
/// A v1 hook gets a fresh instance anyway, but a v2 map mode keeps one
/// instance between events, so without this reset a long session would run
/// out of heap.
fn reset_heap() {
    NEXT.with(|next| *next.borrow_mut() = 0);
}

/// Reserves `length` bytes for the host. Rust's own allocator is untouched;
/// this bump allocator only serves the host's input and scratch buffers.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(length: i32) -> i32 {
    let length = length.max(0) as usize;
    HEAP.with(|heap| {
        let heap = heap.borrow();
        NEXT.with(|next| {
            let mut next = next.borrow_mut();
            let start = (*next + 7) & !7;
            if start + length > heap.len() {
                return 0;
            }
            *next = start + length;
            // The heap lives for the whole program, so this pointer is valid
            // until the next reset.
            unsafe { heap.as_ptr().add(start) as i32 }
        })
    })
}

/// The input slice the host wrote at `(pointer, length)`.
fn input(pointer: i32, length: i32) -> Option<&'static [u8]> {
    if pointer < 0 || length < 0 {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(pointer as *const u8, length as usize) })
}

fn parse(pointer: i32, length: i32) -> Option<Value> {
    serde_json::from_slice(input(pointer, length)?).ok()
}

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn log(level: i32, pointer: i32, length: i32);
}

/// Writes one line to the host's plugin log (`Plugins -> Show log`).
fn log_line(message: &str) {
    // Level 1 is "info"; 0 debug, 2 error, 3 warn.
    unsafe { log(1, message.as_ptr() as i32, message.len() as i32) };
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_id() -> i64 {
    reply("hello-overlay")
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_name() -> i64 {
    reply("Hello overlay")
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_description() -> i64 {
    reply("Minimal v1 guest: flags fixme tags as findings and draws them on the map.")
}

/// One finding per `fixme` tag, or a summary finding when there is none.
#[unsafe(no_mangle)]
pub extern "C" fn validate(pointer: i32, length: i32) -> i64 {
    let answer = (|| {
        let data = parse(pointer, length)?;
        let mut findings = Vec::new();
        for (kind, list) in [
            ("node", &data["nodes"]),
            ("way", &data["ways"]),
            ("relation", &data["relations"]),
        ] {
            let Some(list) = list.as_array() else {
                continue;
            };
            for primitive in list {
                if primitive["deleted"].as_bool().unwrap_or(false) {
                    continue;
                }
                let Some(fixme) = primitive["tags"]["fixme"].as_str() else {
                    continue;
                };
                let id = primitive["id"].as_i64().unwrap_or(0);
                findings.push(json!({
                    "message": format!("fixme on {kind} {id}: {fixme}"),
                    "severity": "warning",
                    "primitives": [{"type": kind, "id": id}],
                }));
                if findings.len() >= 1000 {
                    break;
                }
            }
        }
        if findings.is_empty() {
            findings.push(json!({
                "message": format!(
                    "hello_overlay found no fixme tags in {} nodes and {} ways",
                    data["summary"]["nodes"].as_u64().unwrap_or(0),
                    data["summary"]["ways"].as_u64().unwrap_or(0),
                ),
                "severity": "other",
            }));
        }
        log_line(&format!("hello_overlay: {} finding(s)", findings.len()));
        serde_json::to_vec(&Value::Array(findings)).ok()
    })();
    reset_heap();
    answer.map(reply).unwrap_or(0)
}

/// A marker on every flagged node, a line along every flagged way, one text
/// label, or a hint when the data set has no `fixme` tag.
#[unsafe(no_mangle)]
pub extern "C" fn map_overlays(pointer: i32, length: i32) -> i64 {
    let answer = (|| {
        let data = parse(pointer, length)?;
        let mut positions = std::collections::BTreeMap::new();
        for node in data["nodes"].as_array().into_iter().flatten() {
            if let (Some(id), Some(lat), Some(lon)) = (
                node["id"].as_i64(),
                node["lat"].as_f64(),
                node["lon"].as_f64(),
            ) {
                positions.insert(id, (lat, lon));
            }
        }
        let mut overlays = Vec::new();
        let mut flagged = 0usize;
        let mut first = None;
        for node in data["nodes"].as_array().into_iter().flatten() {
            if node["deleted"].as_bool().unwrap_or(false) {
                continue;
            }
            let Some(fixme) = node["tags"]["fixme"].as_str() else {
                continue;
            };
            let (Some(lat), Some(lon)) = (node["lat"].as_f64(), node["lon"].as_f64()) else {
                continue;
            };
            flagged += 1;
            first.get_or_insert((lat, lon));
            overlays.push(json!({
                "kind": "marker", "lat": lat, "lon": lon,
                "radius": 8, "color": [232, 140, 40, 230],
            }));
            overlays.push(json!({
                "kind": "text", "lat": lat, "lon": lon,
                "text": format!("fixme: {fixme}"), "size": 12,
                "color": [232, 140, 40, 255],
            }));
        }
        for way in data["ways"].as_array().into_iter().flatten() {
            if way["deleted"].as_bool().unwrap_or(false) {
                continue;
            }
            let Some(fixme) = way["tags"]["fixme"].as_str() else {
                continue;
            };
            let points: Vec<[f64; 2]> = way["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_i64())
                .filter_map(|id| positions.get(&id))
                .map(|(lat, lon)| [*lat, *lon])
                .collect();
            if points.len() < 2 {
                continue;
            }
            flagged += 1;
            first.get_or_insert((points[0][0], points[0][1]));
            overlays.push(json!({
                "kind": "line", "points": points,
                "width": 3, "color": [232, 140, 40, 230],
            }));
            overlays.push(json!({
                "kind": "text", "lat": points[0][0], "lon": points[0][1],
                "text": format!("fixme: {fixme}"), "size": 12,
                "color": [232, 140, 40, 255],
            }));
        }
        if let Some((lat, lon)) = first {
            overlays.push(json!({
                "kind": "text", "lat": lat, "lon": lon,
                "text": format!("hello_overlay: {flagged} fixme object(s)"),
                "size": 14, "color": [20, 110, 190, 255],
            }));
        } else if let Some(node) = data["nodes"].as_array().and_then(|nodes| nodes.first()) {
            overlays.push(json!({
                "kind": "text",
                "lat": node["lat"], "lon": node["lon"],
                "text": "hello_overlay: no fixme tags here",
                "size": 14, "color": [20, 140, 90, 255],
            }));
        }
        overlays.truncate(512);
        serde_json::to_vec(&Value::Array(overlays)).ok()
    })();
    reset_heap();
    answer.map(reply).unwrap_or(0)
}
