//! The WASM ABI surface: exports, `env` imports and reusable buffers.
//!
//! The host gives every hook call its own instance except an active map mode,
//! which keeps one instance so a half-drawn building survives between pointer
//! events (ADR-032). Input and scratch buffers are therefore reused per event
//! instead of leaked: the next event's first `alloc` drops the previous ones.
//! The answer buffer lives until the next answer, which the host has already
//! copied out by then.

use std::cell::RefCell;

use crate::host::{Host, Level};
use crate::mode::Mode;
use crate::protocol::{Answer, Event};

const PLUGIN_ID: &str = "buildings-tools";
const PLUGIN_NAME: &str = "Buildings tools";
const PLUGIN_DESCRIPTION: &str = "Draw rectangular buildings aligned to a wall or a selected way.";
const MODES: &str = r#"[{"id":"buildings","name":"Buildings","icon":"buildings","shortcut":"B","cursor":"crosshair"}]"#;

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn get_setting(key_ptr: i32, key_len: i32) -> i64;
    fn set_setting(key_ptr: i32, key_len: i32, value_ptr: i32, value_len: i32) -> i32;
    fn log(level: i32, pointer: i32, length: i32);
}

/// The real host: `env.get_setting` and `env.log` (ADR-031).
struct WasmHost;

impl Host for WasmHost {
    fn setting(&self, key: &str) -> Option<String> {
        let packed = unsafe { get_setting(key.as_ptr() as i32, key.len() as i32) };
        if packed == 0 {
            return None;
        }
        let packed = packed as u64;
        let pointer = (packed >> 32) as u32 as usize;
        let length = (packed & 0xffff_ffff) as usize;
        // The host copied the value into the scratch buffer our own `alloc`
        // reserved for this call, so it is inside our linear memory.
        let bytes = unsafe { std::slice::from_raw_parts(pointer as *const u8, length) };
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    fn set_setting(&self, key: &str, value: &str) -> bool {
        // 0 means stored; 1 is a refusal (over a cap or the plugin quota).
        unsafe {
            set_setting(
                key.as_ptr() as i32,
                key.len() as i32,
                value.as_ptr() as i32,
                value.len() as i32,
            ) == 0
        }
    }

    fn log(&self, level: Level, message: &str) {
        unsafe { log(level as i32, message.as_ptr() as i32, message.len() as i32) }
    }
}

/// Buffers handed to the host through `alloc`, reused across events.
struct Buffers {
    live: Vec<Vec<u8>>,
    /// True between the first `alloc` of a call and the end of `map_mode_event`.
    cycle_open: bool,
}

impl Buffers {
    const fn new() -> Self {
        Self {
            live: Vec::new(),
            cycle_open: false,
        }
    }
}

thread_local! {
    static STATE: RefCell<Mode> = RefCell::new(Mode::new());
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static BUFFERS: RefCell<Buffers> = const { RefCell::new(Buffers::new()) };
}

fn pack(pointer: *const u8, length: usize) -> i64 {
    (((pointer as usize as u64) << 32) | length as u64) as i64
}

fn pack_static(bytes: &'static [u8]) -> i64 {
    pack(bytes.as_ptr(), bytes.len())
}

fn export_json(bytes: Vec<u8>) -> i64 {
    OUTPUT.with(|output| {
        let mut output = output.borrow_mut();
        *output = bytes;
        pack(output.as_ptr(), output.len())
    })
}

/// Reserves `len` bytes the host can write into.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: i32) -> i32 {
    let len = len.max(1) as usize;
    BUFFERS.with(|buffers| {
        let mut buffers = buffers.borrow_mut();
        if !buffers.cycle_open {
            // The previous event's input and scratch are no longer read.
            buffers.live.clear();
            buffers.cycle_open = true;
        }
        let mut buffer = vec![0u8; len];
        let pointer = buffer.as_mut_ptr() as usize as i32;
        buffers.live.push(buffer);
        pointer
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn abi_version() -> i32 {
    2
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_id() -> i64 {
    pack_static(PLUGIN_ID.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_name() -> i64 {
    pack_static(PLUGIN_NAME.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_description() -> i64 {
    pack_static(PLUGIN_DESCRIPTION.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn map_modes() -> i64 {
    export_json(MODES.as_bytes().to_vec())
}

// The host requires the two v1 hook exports even for a v2 map-mode-only
// guest; this plugin adds no validator findings and no overlays.
#[unsafe(no_mangle)]
pub extern "C" fn validate(_pointer: i32, _length: i32) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn map_overlays(_pointer: i32, _length: i32) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn map_mode_event(pointer: i32, length: i32) -> i64 {
    let input = unsafe {
        std::slice::from_raw_parts(pointer as usize as *const u8, length.max(0) as usize)
    };
    let answer = match serde_json::from_slice::<Event>(input) {
        Ok(event) => STATE.with(|state| state.borrow_mut().handle(&event, &WasmHost)),
        Err(error) => Answer::status(format!("Buildings tools: bad event JSON: {error}")),
    };
    // Everything the host wrote for this event has been read.
    BUFFERS.with(|buffers| buffers.borrow_mut().cycle_open = false);
    match serde_json::to_vec(&answer) {
        Ok(bytes) => export_json(bytes),
        Err(_) => export_json(b"{\"consumed\":true}".to_vec()),
    }
}
