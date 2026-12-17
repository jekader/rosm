# Writing a ROSM WASM plugin

This is the contributor guide for third-party plugins: one page from an empty
directory to a guest that ROSM lists, runs and lets you debug. It covers ABI
v1 through the additive v2.1–v2.4 fields, the exact host limits and the two
buildable examples under [`examples/`](examples/).

The reference implementation is `rosm-core/src/plugin/wasm.rs`; the design
rationale is ADR-031 and ADR-032 in `rust/DECISIONS.md`.

## Contents

1. [What a plugin is](#1-what-a-plugin-is)
2. [A minimal guest, step by step](#2-a-minimal-guest-step-by-step)
3. [Imports](#3-imports)
4. [Limits and failure policy](#4-limits-and-failure-policy)
5. [ABI reference](#5-abi-reference)
6. [Trust model](#6-trust-model)
7. [Install and enable](#7-install-and-enable)
8. [Debugging](#8-debugging)
9. [Examples](#9-examples)

## 1. What a plugin is

A ROSM plugin is one WebAssembly module run by the `wasmi` interpreter inside
the GUI. It speaks JSON over its own linear memory: the host writes a JSON
document into guest memory, calls an exported function with `(pointer, length)`,
and the guest answers with a packed pointer/length to JSON it wrote back.
There is no WASI, no filesystem, no network and no process access.

- **One directory.** The host scans `ROSM_PLUGINS_DIR` when set, else
  `$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`, for `*.wasm`
  and `*.wat` files.
- **Enable/disable** happens in Settings → Plugins. The choice is saved in the
  `[plugins]` config table immediately and applied by **Reload plugins**
  without restarting ROSM.
- **Bundled plugins** are shipped inside the binary and copied into the plugin
  directory on first run, so they need no download. Buildings tools is the
  bundled example.
- **Two plugin kinds, one list.** Built-in Rust modules and WASM guests appear
  in the same Settings → Plugins tab with the same name, description and
  checkbox.

A guest can add Validator findings, draw map overlays, expose commands, keep
its own settings and log lines, and (ABI v2) offer map modes that receive
pointer/key events and return an allow-listed list of edit operations.

## 2. A minimal guest, step by step

### 2.1 Prerequisites

```sh
rustup target add wasm32-unknown-unknown   # once per toolchain
rustc --version                           # any recent stable Rust
```

No `wasm-bindgen`, `wasm-pack` or JS glue is needed: the ABI is plain
`extern "C"` exports.

### 2.2 Crate layout

```text
my_plugin/
├── Cargo.toml
├── Cargo.lock          # commit it: the examples build with --locked
└── src/
    └── lib.rs
```

`Cargo.toml`:

```toml
[package]
name = "my-plugin"
version = "0.1.0"
edition = "2024"
publish = false

[lib]
# cdylib is the WASM module; rlib keeps `cargo test` working on the host.
crate-type = ["cdylib", "rlib"]

[dependencies]
# Only what the guest needs. The examples use serde_json to read the input.
serde_json = "1"

# Keep the module well under the host's 512 KiB limit.
[profile.release]
opt-level = "s"
lto = true
strip = true
panic = "abort"
codegen-units = 1

# Its own workspace: the GUI workspace excludes plugins/.
[workspace]
```

The GUI workspace has `exclude = ["plugins"]` in `rust/gui/Cargo.toml`, so a
guest nested under `rust/gui/plugins/` never joins the app build. Keep the
empty `[workspace]` table when you build a guest from a subdirectory of
another workspace.

### 2.3 The required exports

Every guest exports the v1 surface, even one that only offers a v2 map mode
(the host checks it at load):

| Export | Signature | Required | Meaning |
| --- | --- | --- | --- |
| `memory` | linear memory | yes | The only memory the host reads or writes. |
| `alloc` | `(i32) -> i32` | yes | Reserve `len` bytes; return the pointer, or a negative value to fail. |
| `plugin_id` | `() -> i64` | yes | Packed stable id; ASCII letters, digits, `-`, `_`, `.`; 1–64 bytes. |
| `plugin_name` | `() -> i64` | yes | Packed display name. |
| `plugin_description` | `() -> i64` | no | Packed one-sentence description. |
| `validate` | `(i32, i32) -> i64` | yes | Input `(ptr, len)`; packed JSON array of findings. |
| `map_overlays` | `(i32, i32) -> i64` | yes | Input `(ptr, len)`; packed JSON array of overlays. |
| `abi_version` | `() -> i32` | no | Absent = 1; the host accepts 1 and 2. |
| `map_modes` | `() -> i64` | no | ABI v2: packed JSON array of map modes. |
| `map_mode_event` | `(i32, i32) -> i64` | no | ABI v2: one event in, packed answer out. |
| `commands` | `() -> i64` | no | Packed JSON array of `{id, title, shortcut?}`. |
| `run_command` | `(i32, i32, i32, i32) -> i64` | no | `(id_ptr, id_len, ctx_ptr, ctx_len)`; packed action request. |

`commands` and `run_command` are a pair: list commands only if you also handle
them. `abi_version` must be `1` or `2`; any other value refuses the module at
load.

### 2.4 The packed return convention

An `i64` answer packs a guest buffer as:

```text
(pointer as u32 as u64) << 32 | (length as u32 as u64)
```

Copy-pasteable Rust helper:

```rust
fn pack(pointer: usize, length: usize) -> i64 {
    (((pointer as u32 as u64) << 32) | length as u64) as i64
}
```

The host reads the bytes after the export returns, so the buffer must stay
alive. A thread-local `Vec<u8>` is the simplest owner (the examples do this):

```rust
use std::cell::RefCell;

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn reply(text: impl Into<Vec<u8>>) -> i64 {
    OUTPUT.with(|output| {
        let mut output = output.borrow_mut();
        *output = text.into();
        pack(output.as_ptr() as usize, output.len())
    })
}
```

Return `0` (or a length of 0) for "nothing". Do not return a negative value:
the host treats it as a bad answer, not as an empty one.

### 2.5 The allocator gotcha

`alloc` is called **twice per hook call**: once for the input JSON, and once
for a 4096-byte scratch buffer that `env.get_setting` copies values into. A
bump allocator must hand out two different ranges and must not reset between
those two calls. The examples use a thread-local heap and reset the bump
pointer only after the hook returns:

```rust
const HEAP_BYTES: usize = 2 * 1024 * 1024; // input + scratch fit under 4 MiB

thread_local! {
    static HEAP: RefCell<Vec<u8>> = RefCell::new(vec![0; HEAP_BYTES]);
    static NEXT: RefCell<usize> = const { RefCell::new(0) };
}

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
```

`thread_local!` works on `wasm32-unknown-unknown`; no wasm-specific allocator
crate is needed.

### 2.6 Metadata and a hook

```rust
#[unsafe(no_mangle)]
pub extern "C" fn plugin_id() -> i64 {
    reply("my-plugin")
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_name() -> i64 {
    reply("My plugin")
}

#[unsafe(no_mangle)]
pub extern "C" fn validate(pointer: i32, length: i32) -> i64 {
    if pointer < 0 || length < 0 {
        return 0;
    }
    let input = unsafe { std::slice::from_raw_parts(pointer as *const u8, length as usize) };
    let Ok(data) = serde_json::from_slice::<serde_json::Value>(input) else {
        return 0;
    };
    let nodes = data["summary"]["nodes"].as_u64().unwrap_or(0);
    reply(format!(
        r#"[{{"message":"my-plugin saw {nodes} nodes","severity":"other"}}]"#
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn map_overlays(_pointer: i32, _length: i32) -> i64 {
    0
}
```

The host writes the input at the pointer `alloc` returned, then calls the hook
with the same pointer and the byte length. Read it as a byte slice; never keep
the slice after the call returns.

### 2.7 Build and install

```sh
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/my_plugin.wasm ~/.config/rosm/plugins/
```

Then enable it in Settings → Plugins and press **Reload plugins**. The
examples' [`build-examples.sh`](examples/build-examples.sh) does the build,
copy and size check for both example crates and prints the sizes and SHA-256.

### 2.8 A minimal WAT test guest

The host compiles WAT in-process, so this complete module is a usable test
guest without any Rust target. Save it as `hello.wat` in the plugin directory:

```wat
(module
  (import "env" "log" (func $log (param i32 i32 i32)))
  (memory (export "memory") 1 64)

  ;; Bump allocator: the host calls alloc for the input, then for the
  ;; 4096-byte get_setting scratch buffer.
  (global $next (mut i32) (i32.const 1024))
  (func (export "alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $next))
    (global.set $next
      (i32.add (i32.add (global.get $next) (local.get $len)) (i32.const 8)))
    (local.get $ptr))

  ;; plugin_id = "hello" (data at 512, 5 bytes)
  (data (i32.const 512) "hello")
  ;; plugin_name = "Hello WAT" (data at 520, 9 bytes)
  (data (i32.const 520) "Hello WAT")

  (func (export "plugin_id") (result i64)
    (i64.const 0x020000000005))
  (func (export "plugin_name") (result i64)
    (i64.const 0x020800000009))

  ;; Log one line, then return 0 = no findings.
  (func (export "validate") (param $ptr i32) (param $len i32) (result i64)
    (call $log (i32.const 1) (i32.const 512) (i32.const 5))
    (i64.const 0))

  (func (export "map_overlays") (param $ptr i32) (param $len i32) (result i64)
    (i64.const 0))
)
```

Note the constants: `512 << 32 | 5 = 0x020000000005` and
`520 << 32 | 9 = 0x020800000009`. The bump allocator starts at 1024 so the
host's input and scratch never overlap the metadata data segments.

## 3. Imports

The host provides exactly three imports. Any other import refuses the module at
load with a reason in Settings → Plugins.

| Import | Signature | Behaviour |
| --- | --- | --- |
| `env.log` | `(level: i32, ptr: i32, len: i32)` | Appends one line to the plugin log (`Plugins → Show log`). `level` 0 = debug, 1 = info, 2 = error, 3 = warn. Message capped at 4096 bytes; 100 lines per call; a 512-line ring per plugin. |
| `env.get_setting` | `(key_ptr: i32, key_len: i32) -> i64` | Reads this plugin's private setting. Returns the packed value the host copied into the scratch buffer; an unknown key yields a zero-length value, and only a call without a reserved buffer returns `0`. Key ≤ 128 bytes, value ≤ 4096 bytes. |
| `env.set_setting` | `(key_ptr: i32, key_len: i32, val_ptr: i32, val_len: i32) -> i32` | Writes this plugin's private setting. Returns `0` when stored, `1` when rejected (empty/oversized key, value over the caps, or the per-plugin quota). |

Settings persist in the ROSM config under
`[plugins.settings.<plugin-id>]`; only the guest itself can read or write
them. The scratch buffer for `get_setting` is the second `alloc(4096)` call
described above.

## 4. Limits and failure policy

### 4.1 Limits

| Limit | Value |
| --- | --- |
| Module source (WASM or WAT) | 512 KiB |
| Linear memory (one memory, one table) | 4 MiB |
| Table elements | 16,384 |
| Input JSON | 1 MiB |
| Output JSON | 1 MiB |
| Fuel per call (includes `alloc` and the start function) | 50,000,000 |
| Findings per call | 1,000 |
| Overlays per call | 512 |
| Metadata string (`plugin_id`, `plugin_name`, description) | 1,024 bytes |
| One `env.log` message | 4,096 bytes, 100 lines per call, 512 kept per plugin |
| One setting | 128-byte key, 4 KiB value, 64 entries / 64 KiB per plugin |
| Commands | 32 per plugin, 64-byte id, 160-byte title, 32 host actions per run |
| Map modes | 32 per plugin, 64-byte id, 160-character name, 32-byte shortcut |
| Map-mode ops | 4,096 per event, 2,000 nodes per `add_way`, 255 tags per op |
| Refs | 32 per event, 64-byte names, shared by `insert_node`/`add_node`/`add_way` |
| Membership/delete ops | 64 per event, 255-byte role |
| Address nodes | 500 per event, 16 parent memberships each |
| Selection geometry | 5,000 node entries per event |
| Map-mode preview | 64 polylines, 4,096 polyline coordinates, 256 nodes |
| `insert_node` distance | 5 m from the way segment |
| One guest tag | 255-byte key and value, non-empty key, no control characters |
| Guest coordinates | finite WGS84: lat ±90, lon ±180 |
| Status / message text | 1,024 / 2,048 characters |
| One text overlay | 160 characters |

A data set that would serialise over the input limit is skipped before the
JSON is built, so a country-sized extract does not allocate a huge temporary
buffer. The `map_overlays` hook is the one exception: overlays paint the
current view, so when the whole document is over the limit the host hands it
the selection first and then as many primitives of the current viewport as
fit, still under the same limit (no viewport, no trimming). A guest should
therefore treat the overlay input as "what is visible", not as the complete
data set.

### 4.2 Failure policy

| When | Examples | What happens |
| --- | --- | --- |
| Load-time module problem | unsupported import, missing/mistyped export, over 512 KiB, bad `plugin_id`, `abi_version` other than 1/2, duplicate id | The module is skipped; Settings → Plugins lists it under **Skipped WASM plugins** with its path and reason (also on stderr). Other plugins keep running. |
| Metadata problem | unknown mode icon/cursor, duplicate mode id or shortcut, modes without `map_mode_event` | The bad mode is skipped and listed under **Plugin map mode problems**; the module still loads. A shortcut that collides with a built-in command is refused by the GUI the same way. |
| Runtime fatal | trap, fuel exhaustion, malformed answer JSON, unknown op, output over the limit or out of bounds, `alloc` trap | The guest is disabled for the rest of the session with a status line, a log entry and a **Disabled this session** entry in Settings → Plugins. Later calls are no-ops; the app keeps running. |
| Semantic refusal | over 4,096 ops, bad coordinate, tag over 255 bytes, unknown primitive type, missing primitive, unknown ref, malformed preview, non-finite `cursor_angle` | The whole event is refused: no partial edit, no undo entry, a status message. The guest keeps running. |
| Nothing to do | packed answer `0` or empty JSON | No findings/overlays/ops; not an error. |

Never panic in a guest: a Rust panic aborts the module (with
`panic = "abort"`), which the host sees as a trap and disables the guest.

## 5. ABI reference

### 5.1 Versions

`abi_version()` is an export returning `i32`. Absent means v1. The host
accepts 1 and 2 and refuses anything else at load. The v2.x names below are
labels for additive fields: **all of v2.1–v2.4 still answer `abi_version == 2`**,
and a guest opts in simply by reading or writing the new field.

| Version | Adds | `abi_version` |
| --- | --- | --- |
| v1 | `validate`, `map_overlays`, metadata, settings, commands. | absent or 1 |
| v2 | `map_modes`, `map_mode_event`; map-mode events and edit ops. | 2 |
| v2.1 | Event `selection_geometry`; `add_way` answer flag `select`. | 2 |
| v2.2 | Event `hover`; answer `preview`; op `insert_node`; refs. | 2 |
| v2.3 | Key events; answer `cursor_angle`. | 2 |
| v2.4 | Refs on `add_node`/`add_way`; event `address_nodes`; ops `add_member`, `remove_member`, `delete`. | 2 |

A v1 guest is unchanged: same exports, same input JSON, same limits. A v2
guest that ignores the newer fields stays compatible.

### 5.2 Hook input (v1 `validate` / `map_overlays`, and `run_command` context)

The host writes one JSON object:

| Field | Type | Meaning |
| --- | --- | --- |
| `selection_active` | `0`/`1` | Fixed-width prologue; byte 20 of the object. |
| `viewport_active` | `0`/`1` | Fixed-width prologue; byte 40. |
| `bounds` | object or `null` | Data-set extent: `{min_lat, min_lon, max_lat, max_lon}`. |
| `viewport` | object or `null` | Current map-canvas box, same shape. |
| `active_layer` | object or `null` | `{name, extent}`; `extent` may be `null`. |
| `summary` | object | `{nodes, ways, relations}` counts. |
| `selection_summary` | object | `{nodes: [id...], ways: [...], relations: [...]}`. |
| `selection` | array | Selected primitives in click order: `{type, id, tags}`; a node also has `lat`, `lon`. |
| `nodes` | array | `{id, lat, lon, tags, deleted}`. |
| `ways` | array | `{id, nodes: [id...], tags, deleted}`. |
| `relations` | array | `{id, members: [{type, ref, role}], tags, deleted}`. |

`tags` is always an object of string to string. A tiny guest that does not
want a JSON parser can branch on the two prologue bytes, but the full fields
remain authoritative.

### 5.3 Findings (`validate` answer)

```json
[{"message": "add a name", "description": "optional", "severity": "warning",
  "primitives": [{"type": "node", "id": 7}]}]
```

| Field | Type | Notes |
| --- | --- | --- |
| `message` | string | Required in practice; an empty message drops the finding. Kept to 2,048 characters. |
| `description` | string? | Optional; kept to 2,048 characters. |
| `severity` | string? | `error`, `warning` (default) or `other`. |
| `primitives` | array | `{type, id}` with type `node`, `way` or `relation`; unknown types are dropped. |

At most 1,000 findings per call. The host names the Validator test
`WASM plugin: <plugin name>`; a `test` field from the guest is ignored.

### 5.4 Overlays (`map_overlays` answer)

```json
[{"kind":"marker","lat":52.5,"lon":13.4,"radius":9,"color":[232,72,64,220]},
 {"kind":"line","points":[[52.5,13.4],[52.6,13.5]],"width":2,"color":[0,120,255,200]},
 {"kind":"arrow","from":[52.5,13.4],"to":[52.6,13.5],"width":2,"color":[240,132,52,235]},
 {"kind":"text","lat":52.5,"lon":13.4,"text":"Selected bench","size":12,"color":[20,110,190,255]}]
```

| `kind` | Fields | Defaults / clamps |
| --- | --- | --- |
| `marker` | `lat`, `lon`, `radius?`, `color?` | radius 6, clamped 0.5–64 points; colour `[232,72,64,220]`. |
| `line` | `points: [[lat,lon]...]`, `width?`, `color?` | width 2, clamped 0.5–32; needs at least two valid points; at most 4,096. |
| `arrow` | `from: [lat,lon]`, `to: [lat,lon]`, `width?`, `color?` | width 2, clamped 0.5–32. |
| `text` | `lat`, `lon`, `text`, `size?`, `color?` | size 12, clamped 6–48; one line, control characters dropped, 160 characters; empty text is dropped. |

Every coordinate must be finite WGS84 (`lat` −90…90, `lon` −180…180), or the
overlay is dropped. At most 512 overlays per call. Overlays are read-only and
are painted after the data layers.

### 5.5 Commands (optional v1 exports)

`commands()` returns `[{"id":"greet","title":"Greet","shortcut":"Ctrl+Alt+G"}]`.
`id` is 1–64 bytes of ASCII letters, digits, `-`, `_`, `.`; `title` is 1–160
bytes; `shortcut` is only a display hint (the host does not register it).

`run_command(id_ptr, id_len, ctx_ptr, ctx_len)` gets the same context JSON as a
hook and answers with allow-listed host actions:

```json
{"actions":[
  {"action":"zoom","bbox":{"min_lat":52.4,"min_lon":13.3,"max_lat":52.6,"max_lon":13.5}},
  {"action":"select","ids":[{"type":"node","id":7},{"type":"way","id":2}]},
  {"action":"message","text":"Shown in a small dialog"},
  {"action":"status","text":"Shown in the status bar"}]}
```

Those four are the whole allow-list; an unknown action or invalid bbox rejects
the result. A command cannot edit the document.

### 5.6 Map modes (`map_modes`, ABI v2)

`map_modes()` returns packed JSON:

```json
[{"id":"benches","name":"Mark benches","icon":"buildings","shortcut":"K","cursor":"crosshair"}]
```

| Field | Rules |
| --- | --- |
| `id` | Required, 1–64 bytes of ASCII letters, digits, `-`, `_`, `.`; unique per plugin. |
| `name` | 1–160 characters. |
| `icon` | Required; a host icon name. Currently only `buildings`. |
| `shortcut` | Optional, ≤ 32 bytes of ASCII letters, digits and `+`; unique among the plugin's modes and not colliding with a built-in command. |
| `cursor` | Optional; `crosshair` (default), `default`, `grab`, `grabbing`, `move` or `pointer`. |

At most 32 modes. A bad entry is skipped with a problem, never a panic. A
module that offers modes without exporting `map_mode_event` gets no modes.

### 5.7 Map-mode event (`map_mode_event` input)

One event object per pointer action. Field order is fixed with `kind` first so
a tiny guest can branch on one byte, but real guests must parse the JSON:

```json
{"kind":"press","mode":"benches","screen":[400.0,300.0],"lat":52.5,"lon":13.4,
 "hover":{"kind":"node","id":7,"lat":52.5,"lon":13.4},"buttons":1,
 "modifiers":{"shift":false,"ctrl":false,"alt":false},
 "size":[800.0,600.0],"data":{"nodes":10,"ways":2,"relations":0},
 "selection":{"nodes":[7],"ways":[],"relations":[]},
 "selection_geometry":{"nodes":[{"id":7,"lat":52.5,"lon":13.4}],
   "ways":[{"id":2,"nodes":[{"id":3,"lat":52.5,"lon":13.4}]}]},
 "address_nodes":[{"id":9,"lat":52.5,"lon":13.4,
   "tags":{"addr:housenumber":"12"},"parents":[{"relation":20,"role":"label"}]}]}
```

| Field | Type | Since | Meaning |
| --- | --- | --- | --- |
| `kind` | string | v2 | `press`, `drag`, `release`, `move`, `doubleclick`, `escape` or `key`. |
| `key` | string | v2.3 | Key events only. Lower-case letter, `escape`, `backspace` or `enter`; ≤ 16 bytes. The host forwards letters, Backspace and Enter; Escape and the mode's own shortcut stay host-owned. |
| `alt`, `ctrl`, `shift` | bool | v2.3 | Key events only, right after `key`; the `modifiers` object repeats them. |
| `repeat` | bool | v2.3 | Key events only: auto-repeat. |
| `mode` | string | v2 | The active mode id. |
| `screen` | `[f32, f32]` | v2 | Pointer position in canvas points. |
| `lat`, `lon` | number or `null` | v2 | Geographic point under the pointer. `null` for Escape; a key event repeats the last pointer position (`null` before any). |
| `hover` | object or `null` | v2.2 | Host hit test with the select tool's priority: `null`, `{kind:"node",id,lat,lon}` or `{kind:"way",id,segment,lat,lon}` (pointer projected onto the segment). |
| `buttons` | integer | v2 | Bitmask: 1 primary, 2 secondary, 4 middle. |
| `modifiers` | object | v2 | `{shift, ctrl, alt}` booleans. |
| `size` | `[f32, f32]` | v2 | Map canvas size in points. |
| `data` | object | v2 | `{nodes, ways, relations}` counts of the active layer. |
| `selection` | object | v2 | `{nodes:[id...], ways:[...], relations:[...]}`. |
| `selection_geometry` | object | v2.1 | `{nodes:[{id,lat,lon}], ways:[{id,nodes:[{id,lat,lon}]}], truncated?}`. Capped at 5,000 node entries; `truncated:true` when something did not fit. Relations are omitted. |
| `address_nodes` | array | v2.4 | `addr:housenumber` nodes of the current view: `{id,lat,lon,tags,parents:[{relation,role}]}`; at most 500 nodes and 16 parents each. |

Event kinds: `press`, `drag`, `release`, `move`, `doubleclick` and `escape`
come from the pointer; `key` from the keyboard while a plugin mode is active.
Escape is delivered once and then leaves the mode. The mode owns primary
pointer events while active; the right button still pans and the wheel zooms.

### 5.8 Map-mode answer (`map_mode_event` output)

```json
{"ops":[{"op":"add_node","lat":52.5,"lon":13.4,"tags":{"amenity":"bench"}}],
 "status":"Added a bench","consumed":true,
 "preview":{"polylines":[[[52.5,13.4],[52.5,13.41]]],"nodes":[[52.5,13.4]],
            "circle":{"center":[52.5,13.4],"radius_m":2.5}},
 "cursor_angle":45.0}
```

| Field | Type | Since | Meaning |
| --- | --- | --- | --- |
| `ops` | array | v2 | Edit ops, at most 4,096. Default empty. |
| `status` | string | v2 | Optional status-bar line, ≤ 1,024 characters. |
| `consumed` | bool | v2 | Whether the mode handled the event; default `false`. |
| `preview` | object | v2.2 | Paint-only: `{polylines:[[[lat,lon],...]], nodes:[[lat,lon]], circle:{center:[lat,lon],radius_m}}`. Caps 64 / 4,096 / 256. Never an edit, never in undo. Absent or empty clears it. |
| `cursor_angle` | number | v2.3 | Degrees clockwise from screen up; normalised to 0..360. Rotates only the mode's cursor sprite while a preview is active. |

A malformed `preview` is a semantic refusal (status message, preview cleared),
not a guest kill.

### 5.9 Edit ops

Every op is validated before anything changes; the whole list is applied as
**one undoable `Editor` command** on the active data layer, so undo/redo, the
dirty flag and the active layer behave exactly as a user edit.

| `op` | Fields | Since |
| --- | --- | --- |
| `add_node` | `lat`, `lon`, `tags?`, `as?` | v2 (`as` v2.4) |
| `add_way` | `nodes: [id or {lat,lon} or {ref}]`, `tags?`, `select?`, `as?` | v2 (`select` v2.1, refs v2.2, `as` v2.4) |
| `insert_node` | `way: id`, `lat`, `lon`, `as?` | v2.2 |
| `set_tags` | `type`, `id`, `tags` | v2 |
| `select` | `type`, `id` | v2 |
| `clear_selection` | — | v2 |
| `message` | `text` | v2 |
| `add_member` | `relation: id`, `type`, `id` (number or `{ref}`), `role?` | v2.4 |
| `remove_member` | `relation: id`, `type`, `id` (number or `{ref}`), `role?` | v2.4 |
| `delete` | `type`, `id` (number or `{ref}`) | v2.4 |

Details:

- `tags` defaults to `{}`. A key must be non-empty and, with its value, at most
  255 bytes with no control characters; at most 255 tags per op.
- `add_way` accepts existing node ids, new `{lat,lon}` entries and (v2.2)
  `{ref}` entries. Coordinate entries at the same position reuse one created
  node, so `[a, b, a]` is a genuinely closed ring. `select: true` (v2.1)
  selects the created way, whose id the guest cannot know in advance.
- `insert_node` inserts a node into the nearest segment of `way` when the
  point is within 5 m; the node and the way change in the same undo step.
- `set_tags` merges the given keys into the primitive's tags (other keys
  stay) and marks it modified.
- `select` adds to the GUI selection in order; `clear_selection` empties it;
  `message` shows a message. Those three create no undo step.
- `add_member` adds one membership (a duplicate member with the same role is
  refused), `remove_member` removes exactly one (a missing one is refused),
  and `delete` is refused while a live way or relation still references the
  primitive - the same op list may remove the reference or delete the
  referrer. The relation must exist and not be deleted.
- `type` is `node`, `way` or `relation`; ids must not be 0 and must exist.
- An event with only selection/message ops changes no data and adds no undo
  step.

### 5.10 Refs

Refs let one event refer to something it just created:

| Piece | Since | Meaning |
| --- | --- | --- |
| `insert_node` `"as":"p1"` | v2.2 | Names the inserted node. |
| `add_way` node entry `{"ref":"p1"}` | v2.2 | Uses that node in a way. |
| `add_node` / `add_way` `"as":"b1"` | v2.4 | Names the created node / way. |
| membership/delete `"id":{"ref":"b1"}` | v2.4 | Uses that primitive as the member or target. |

Rules:

- One ref namespace per event, shared by `insert_node`, `add_node` and
  `add_way`; at most 32 refs.
- A name is 1–64 bytes with no control characters.
- A duplicate declaration, an unknown ref, or a ref used as the wrong
  primitive type refuses the whole event with no partial edit.
- For `add_member`/`remove_member`, the op's `type` must match the primitive
  the ref named.

## 6. Trust model

- **Sandbox.** `wasmi` runs the module; the host exposes only `env.log`,
  `env.get_setting` and `env.set_setting`. There is no WASI, filesystem,
  network, socket, process, clock or random import, and no direct editor,
  clipboard, undo or upload handle.
- **Read-only by default.** Findings and overlays only describe the data. The
  sole edit path is the map-mode op allow-list, applied to the **active data
  layer** only; a guest cannot name another layer.
- **Atomic edits.** All ops of one event become one undoable command, or
  nothing at all. A guest cannot leave a half-applied edit.
- **Local trust.** A module inside the user plugin directory
  (`$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`) runs
  normally. `ROSM_PLUGINS_DIR` only changes where the GUI scans; it is not a
  trusted location. A module elsewhere is listed but disabled until its exact
  SHA-256 is trusted (Settings → Plugins → **Trust this build**), stored as
  `"absolute/path" = "sha256"` in `[plugin_trust]`. If the bytes change, the
  entry is revoked. This is content-addressed local trust, not publisher
  identity or a signature format.
- **Trusting a build.** Settings → Plugins shows every disk module's SHA-256.
  A module outside the user directory says **blocked: untrusted** with a
  **Trust this build** button; the checkbox stays disabled until you press
  it. Trust records that path and that exact hash, so rebuilding the
  module changes the hash and it is untrusted again until you trust it anew.
- **Resource bounds.** Module size, memory, input/output, fuel and the op caps
  above bound what one guest can do.

## 7. Install and enable

1. Copy the module into `~/.config/rosm/plugins/` (create the directory if
   needed), or set `ROSM_PLUGINS_DIR` to another directory. A `.wat` file works
   too.
2. Open **Settings → Plugins** (the Preferences dialog, `F12`; menu
   **Edit → Preferences…**).
3. **Trust the build when it is not in the user plugin directory.** A module
   loaded through `ROSM_PLUGINS_DIR` (or copied from a download folder) is
   listed as **blocked: untrusted** with its SHA-256 and a **Trust this build**
   button. Press it once for that exact module; the checkbox stays disabled
   until then. Trust is recorded per path and hash in `[plugin_trust]`,
   so a rebuilt module (new SHA-256) is untrusted again and must be trusted
   again.
4. Tick the plugin's checkbox and press **Reload plugins**. No restart is
   needed.
5. For a guest with a map mode, click its toolbar toggle or press its
   shortcut; **Esc** leaves the mode. Guest commands appear in the top-level
   **Plugins** menu.

A module in the user plugin directory needs no trust step: that directory is
trusted by location. Bundled plugins (Buildings tools) are already copied into
it on first run, so they need no download either: just tick and reload.

## 8. Debugging

### 8.1 Show log

`env.log` lines go to stderr and to a per-plugin ring buffer of 512 lines,
shown by **Plugins → Show log** (menu) or **Settings → Plugins → Show log**.
Each line carries the plugin id and a UTC timestamp.

### 8.2 Entries in Settings → Plugins

| Section | Shows |
| --- | --- |
| **Skipped WASM plugins** | Each module that failed to load, with path and reason. |
| **Plugin map mode problems** | Modes dropped for a bad icon, cursor, id, shortcut or a missing `map_mode_event`. |
| **Disabled this session** | Guests disabled by a trap, fuel exhaustion or garbage output, with the reason. |
| **Plugins outside the user plugin directory** | Untrusted modules, with SHA-256 and **Trust this build**. |

### 8.3 Script hooks

The scripted test/screenshot path (`--script FILE`) has plugin commands:

| Command | Effect |
| --- | --- |
| `plugin-enable <id>` / `plugin-disable <id>` | Set the preference and apply it immediately. |
| `plugin-apply` | Apply saved preferences without restarting. |
| `plugin-setting <id> <key> <value>` | Write a guest setting (the value is the rest of the line). |
| `plugin-mode <id>:<mode>` | Activate one map mode. |
| `plugin-event <kind> [lat lon] [alt] [ctrl] [shift]` | Queue `press`, `drag`, `release`, `move`, `doubleclick` or `escape`; the point is optional. |
| `plugin-event key <key> [alt] [ctrl] [shift]` | Queue a key event. |
| `preferences-scroll <points>` | Scroll the Preferences tab body by this many points, so a screenshot can show an entry below the fold. |

Queued events run on the first painted frame, so a script's `expect-counts`
still sees the document before the event. Assert the resulting edit in a unit
test (the examples' test does) or inspect the screenshot.

### 8.4 Reproduce an event sequence headlessly

```sh
# A throwaway config keeps the screenshots from touching your real settings.
CFG=/tmp/rosm-plugin-config
mkdir -p "$CFG/rosm/plugins"
cp rust/gui/plugins/examples/mark_benches/mark_benches.wasm "$CFG/rosm/plugins/"

XDG_CONFIG_HOME="$CFG" cargo run --manifest-path rust/gui/Cargo.toml -- \
  --screenshot /tmp/mark-benches.png --size 1280x800 \
  --script rust/gui/fixtures/plugin-mark-benches-mode.script \
  rust/gui/fixtures/plugins.osm
```

The same recipe with `plugin-hello-overlay.script` renders the v1 overlay. The
preferences screenshot instead runs from `ROSM_PLUGINS_DIR`, which is not a
trusted location, so `fixtures/plugin-examples-preferences.sh` seeds
`[plugin_trust]` with the current `hello_overlay.wasm` SHA-256 before running
`plugin-examples-preferences.script`. Useful flags: `--script-times` prints
per-command timings, `--check-layout` reports clipped text, and `--size WxH`
changes the frame.

A `--script` run without `--screenshot` executes the script and exits without
opening a window, which is handy for `counts`/`expect-counts` checks.

### 8.5 Common failures

| Symptom | Likely cause |
| --- | --- |
| `missing exported function validate` | Every guest exports the v1 hooks, even a mode-only v2 guest. |
| `unsupported ABI version 3` | `abi_version` must be 1 or 2. |
| Metadata or answer reads garbage | A negative pointer, or an output buffer that was freed before the host read it. Keep it in a static/thread-local. |
| Input is corrupted by `get_setting` | `alloc` returned the same address twice; the host calls it for input and for 4096 scratch bytes. |
| Mode missing from the toolbar | An unknown icon/cursor, a duplicate or colliding shortcut, or no `map_mode_event`; see **Plugin map mode problems**. |
| Checkbox disabled and the plugin never starts | The module is outside the user plugin directory and shows **blocked: untrusted**; press **Trust this build** (a rebuilt module has a new SHA-256 and needs it again). |
| Guest silently stops | It was disabled after a trap/garbage answer; see **Disabled this session** and Show log. |
| Edit refused with a status | A semantic limit (ops, coordinates, tags, refs, missing primitive); the guest is still running. |

## 9. Examples

Two complete guests live under [`examples/`](examples/):

| Example | ABI | Shows |
| --- | --- | --- |
| [`hello_overlay`](examples/hello_overlay/) | v1 | Reading the data-set JSON, returning a finding per `fixme` tag, drawing markers, a polyline and text labels. |
| [`mark_benches`](examples/mark_benches/) | v2 | A map mode with hover snapping, a circle preview, `add_node`/`set_tags`/`add_way` + `select`, status text and `consumed`. |

Both have a committed `.wasm`, a README with the exact build and install
commands, and a test in `rust/gui/tests/plugin_examples.rs` that loads the
committed artifact through the host. Rebuild both with:

```sh
rust/gui/plugins/examples/build-examples.sh
```

It prints each module's size and SHA-256 and fails if one crosses 512 KiB.
