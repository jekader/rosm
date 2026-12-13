//! Mark benches: a small editing map mode (ABI v2).
//!
//! The mode shows a preview under the pointer, uses the host's `hover` hit
//! test to snap onto an existing node or way, and on a click returns edit ops,
//! a status line and `consumed: true`. The host validates the ops and applies
//! them as ONE undoable command on the active layer; the guest never holds the
//! editor. See `rust/gui/plugins/README.md` for the full ABI.

use std::cell::RefCell;

use serde_json::{Value, json};

/// The guest heap: 1 MiB of input plus the `get_setting` scratch fits well
/// under the host's 4 MiB memory limit, and the bump pointer is reset after
/// every event.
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
fn reply(text: impl Into<Vec<u8>>) -> i64 {
    OUTPUT.with(|output| {
        let mut output = output.borrow_mut();
        *output = text.into();
        pack(output.as_ptr() as usize, output.len())
    })
}

/// Resets the bump allocator at the end of an event.
///
/// A map mode keeps one instance between events (ADR-032), so this is what
/// keeps a long editing session from exhausting the heap.
fn reset_heap() {
    NEXT.with(|next| *next.borrow_mut() = 0);
}

/// Reserves `length` bytes for the host's input and scratch buffers.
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
            unsafe { heap.as_ptr().add(start) as i32 }
        })
    })
}

fn parse(pointer: i32, length: i32) -> Option<Value> {
    if pointer < 0 || length < 0 {
        return None;
    }
    let input = unsafe { std::slice::from_raw_parts(pointer as *const u8, length as usize) };
    serde_json::from_slice(input).ok()
}

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn log(level: i32, pointer: i32, length: i32);
}

fn log_line(message: &str) {
    unsafe { log(1, message.as_ptr() as i32, message.len() as i32) };
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_id() -> i64 {
    reply("mark-benches")
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_name() -> i64 {
    reply("Mark benches")
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_description() -> i64 {
    reply("Example v2 guest: a map mode with hover, preview, edit ops and a status line.")
}

/// Declares ABI v2; without this export the host would treat the guest as v1
/// and never call `map_modes` or `map_mode_event`.
#[unsafe(no_mangle)]
pub extern "C" fn abi_version() -> i32 {
    2
}

// Every guest exports the v1 hooks, even one that only offers a map mode:
// the host checks them at load. Returning 0 means "nothing".
#[unsafe(no_mangle)]
pub extern "C" fn validate(_pointer: i32, _length: i32) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn map_overlays(_pointer: i32, _length: i32) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn map_modes() -> i64 {
    reply(
        br#"[{"id":"benches","name":"Mark benches","icon":"buildings","shortcut":"K","cursor":"crosshair"}]"#
            .to_vec(),
    )
}

/// One event in, one answer out.
///
/// `kind` is always the first field, but a real guest parses the JSON instead
/// of relying on offsets. The answer carries `ops`, an optional `status`, a
/// `preview` and `consumed`; `preview` is paint-only and never an edit.
#[unsafe(no_mangle)]
pub extern "C" fn map_mode_event(pointer: i32, length: i32) -> i64 {
    let answer = (|| {
        let event = parse(pointer, length)?;
        let kind = event["kind"].as_str().unwrap_or("");
        let lat = event["lat"].as_f64();
        let lon = event["lon"].as_f64();
        let hover = &event["hover"];
        let hover_kind = hover["kind"].as_str();
        let hover_id = hover["id"].as_i64();
        // The host projects the pointer onto the hovered way, so this is the
        // snapped point when there is one.
        let hover_position = match (hover["lat"].as_f64(), hover["lon"].as_f64()) {
            (Some(lat), Some(lon)) => Some((lat, lon)),
            _ => None,
        };
        let point = hover_position.or_else(|| lat.zip(lon));

        let answer = match kind {
            "move" | "drag" => {
                let mut answer = json!({"ops": [], "consumed": true});
                if let Some((lat, lon)) = point {
                    answer["preview"] = json!({
                        "nodes": [[lat, lon]],
                        "circle": {"center": [lat, lon], "radius_m": 2.5},
                    });
                    answer["status"] = json!(match (hover_kind, hover_id) {
                        (Some("node"), Some(id)) =>
                            format!("Over node {id}: click to tag it as a bench"),
                        (Some("way"), Some(id)) => format!("Over way {id}: click to add a bench"),
                        _ => "Click to add a bench".to_owned(),
                    });
                }
                answer
            }
            "press" => {
                let mut ops = Vec::new();
                let status = match (hover_kind, hover_id) {
                    (Some("node"), Some(id)) => {
                        // set_tags merges into the existing tags.
                        ops.push(json!({
                            "op": "set_tags", "type": "node", "id": id,
                            "tags": {"amenity": "bench"},
                        }));
                        format!("Tagged node {id} as a bench")
                    }
                    (Some("way"), Some(id)) => {
                        if let Some((lat, lon)) = point {
                            ops.push(json!({
                                "op": "add_node", "lat": lat, "lon": lon,
                                "tags": {"amenity": "bench"},
                            }));
                            format!("Added a bench beside way {id}")
                        } else {
                            "No position in this event".to_owned()
                        }
                    }
                    _ => {
                        if let Some((lat, lon)) = point {
                            ops.push(json!({
                                "op": "add_node", "lat": lat, "lon": lon,
                                "tags": {"amenity": "bench", "backrest": "yes"},
                            }));
                            "Added a bench".to_owned()
                        } else {
                            "No position in this event".to_owned()
                        }
                    }
                };
                log_line(&status);
                json!({"ops": ops, "status": status, "consumed": true})
            }
            "doubleclick" => {
                // A way demonstrates `add_way` with `select` (ABI v2.1): the
                // host selects it because the guest cannot know its new id.
                let (lat, lon) = point.unwrap_or((0.0, 0.0));
                json!({
                    "ops": [{
                        "op": "add_way",
                        "nodes": [
                            {"lat": lat - 0.00002, "lon": lon - 0.00003},
                            {"lat": lat - 0.00002, "lon": lon + 0.00003},
                            {"lat": lat + 0.00002, "lon": lon + 0.00003},
                            {"lat": lat + 0.00002, "lon": lon - 0.00003},
                            {"lat": lat - 0.00002, "lon": lon - 0.00003},
                        ],
                        "tags": {"amenity": "bench", "bench": "yes"},
                        "select": true,
                    }],
                    "status": "Added a bench way and selected it",
                    "consumed": true,
                })
            }
            "escape" => json!({
                "ops": [], "status": "Mark benches: cancelled", "consumed": true,
            }),
            "key" => json!({
                "ops": [],
                "status": format!(
                    "Mark benches: key {} (alt {}, ctrl {}, shift {}, repeat {})",
                    event["key"].as_str().unwrap_or("?"),
                    event["alt"].as_bool().unwrap_or(false),
                    event["ctrl"].as_bool().unwrap_or(false),
                    event["shift"].as_bool().unwrap_or(false),
                    event["repeat"].as_bool().unwrap_or(false),
                ),
                "consumed": true,
            }),
            // Release and unknown kinds clear the preview and keep the last
            // status line.
            _ => json!({"ops": [], "preview": {}, "consumed": true}),
        };
        serde_json::to_vec(&answer).ok()
    })();
    reset_heap();
    answer.map(reply).unwrap_or(0)
}
