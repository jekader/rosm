//! The WASM plugin host (ADR-031, ADR-032).
//!
//! A guest is one WebAssembly module. The host compiles it once, checks that
//! it imports nothing but `env.log` (and the optional settings imports), reads
//! its metadata, and then instantiates a fresh store for every hook call, so
//! guest memory and globals never leak from one call into the next.
//!
//! # ABI
//!
//! JSON is passed through the guest's exported `memory`:
//!
//! - The host calls `alloc(len: i32) -> i32` to reserve an input buffer.
//! - It writes the data-set JSON at that pointer and calls
//!   `validate(ptr: i32, len: i32) -> i64` or
//!   `map_overlays(ptr: i32, len: i32) -> i64`.
//! - The `i64` result packs an output buffer: `(ptr as u32 as u64) << 32 | len`.
//!   A negative value and a zero-length result mean "nothing". The host reads
//!   at most [`MAX_OUTPUT_BYTES`] from it.
//! - `plugin_id()` and `plugin_name()` return metadata the same packed way;
//!   `plugin_description()` is optional. They take no arguments.
//! - `commands()` is optional and returns a packed JSON array of
//!   `{id,title,shortcut?}`; `run_command(id_ptr, id_len, ctx_ptr, ctx_len)`
//!   runs one and returns packed JSON with allow-listed host actions.
//! - `abi_version() -> i32` is optional: absent means ABI 1, `2` adds map
//!   modes. A v1 guest keeps working unchanged.
//! - `map_modes() -> i64` (v2) returns packed JSON
//!   `[{id,name,icon,shortcut?,cursor?}]`; `map_mode_event(ptr, len) -> i64`
//!   receives one event JSON and returns `{ops,status?,consumed}`. The host
//!   validates every op and applies the list as one undoable edit on the
//!   active data layer through the editor command path.
//! - The host imports are `env.log(level: i32, ptr: i32, len: i32)`,
//!   `env.get_setting(key_ptr, key_len) -> i64` and
//!   `env.set_setting(key_ptr, key_len, val_ptr, val_len) -> i32`. The level is
//!   passed through as text and the message is capped; the setting calls are
//!   the guest's only way to its private per-plugin store.
//!
//! The input JSON has `bounds` (`null` or a `{min_lat,min_lon,max_lat,max_lon}`
//! object), `viewport` (the same shape for the current map view, or `null`),
//! `active_layer` (`null` or `{name,extent}`), `summary`
//! (`{nodes,ways,relations}` counts), `selection_summary` (ids split by type),
//! `selection` (an array of `{type,id,tags}` plus `lat`/`lon` for a node),
//! `nodes` (`{id,lat,lon,tags,deleted}`), `ways` (`{id,nodes,tags,deleted}`) and
//! `relations` (`{id,members:[{type,ref,role}],tags,deleted}`). The
//! `map_overlays` hook may get a smaller document: when the full one would
//! exceed the input limit, the host keeps the selection and fills up with
//! primitives of the current viewport instead of failing the hook (no
//! viewport, no trimming). Every other hook keeps the all-or-nothing limit.
//! Findings are an array of `{message,description?,severity?,primitives:[{type,id}]}` and
//! overlays are an array of `{kind:"marker"|"line"|"arrow"|"text",...}`;
//! DESIGN.md documents the exact fields.
//!
//! # Trust
//!
//! A module inside the user plugin directory runs; a module elsewhere is only
//! loaded when its SHA-256 is on the allow-list ([`crate::plugin::trust`]).
//! [`load_dir_with_trust`] applies that policy. An untrusted module stays in
//! the report so Preferences can show its hash and reason, but the registry
//! never starts it.
//!
//! # Limits
//!
//! The host enforces every limit in [`Limits`]: module size, linear memory,
//! input/output size, fuel per call, and the number of findings/overlays. Any
//! bad module is skipped at load with a reason; a guest that traps, loops or
//! returns garbage during a hook is disabled for the session with a status
//! line, and yields no findings/overlays. Neither path panics.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use wasmi::{
    Caller, Config, Engine, Extern, ExternType, Instance, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, ValType,
};

use crate::model::{DataSet, Relation, Tags, Way};
use crate::plugin::trust::{ModuleTrust, TrustPolicy, sha256_hex};
use crate::plugin::{
    ActiveLayer, HoverTarget, MAP_MODE_CURSORS, MAP_MODE_ICONS, MAX_ADDRESS_NODES,
    MAX_ADDRESS_NODE_PARENTS, MAX_MAP_MODE_MEMBERSHIP_OPS, MAX_MAP_MODE_MESSAGE_CHARS,
    MAX_MAP_MODE_OPS, MAX_MAP_MODE_REF_BYTES, MAX_MAP_MODE_ROLE_BYTES, MAX_MAP_MODE_SELECTION_NODES,
    MAX_MAP_MODE_STATUS_CHARS, MAX_MAP_MODE_WAY_NODES, MAX_MAP_MODES, MAX_PLUGIN_TAG_BYTES,
    MAX_PLUGIN_TAGS, MAX_PREVIEW_COORDINATES, MAX_PREVIEW_NODES, MAX_PREVIEW_POLYLINES, MapMode,
    MapModeEvent, MapModeEventKind, MapModeId, MapModeOp, MapModePreview, MapModeResult,
    MapModeWayNode, MapOverlay, Plugin, PluginAction, PluginCommand, PluginContext, PluginLogLine,
    PreviewCircle, TEXT_OVERLAY_MAX_CHARS, valid_wgs84,
};
use crate::validation::{Primitive, Severity, ValidationError};

use crate::editor::Primitive as EditorPrimitive;

/// Environment variable that overrides the plugin directory.
pub const PLUGINS_DIR_ENV: &str = "ROSM_PLUGINS_DIR";

/// Largest accepted module source (WASM binary or WAT text).
pub const MAX_MODULE_BYTES: usize = 512 * 1024;
/// Largest linear memory a guest may instantiate or grow to.
pub const MAX_MEMORY_BYTES: usize = 4 * 1024 * 1024;
/// Largest data-set JSON the host writes into a guest.
pub const MAX_INPUT_BYTES: usize = 1024 * 1024;
/// Largest JSON result the host reads back from a guest.
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// Instruction budget for one hook call (and for the module start function).
pub const MAX_FUEL: u64 = 50_000_000;
/// Most validator findings one hook call may return.
pub const MAX_FINDINGS: usize = 1_000;
/// Most map overlays one hook call may return.
pub const MAX_OVERLAYS: usize = 512;
/// Longest metadata string (`plugin_id`, `plugin_name`, description).
pub const MAX_METADATA_BYTES: usize = 1024;
/// Longest single host log message copied from guest memory.
pub const MAX_LOG_BYTES: usize = 4096;
/// Most log lines kept per instantiation.
pub const MAX_LOG_LINES: usize = 100;
/// Most log lines kept in a plugin's panel ring buffer across calls.
pub const MAX_LOG_LINES_KEPT: usize = 512;
/// Longest setting key a guest may read or write.
pub const MAX_SETTING_KEY_BYTES: usize = 128;
/// Longest setting value a guest may read or write.
pub const MAX_SETTING_VALUE_BYTES: usize = 4096;
/// Most settings one plugin may store.
pub const MAX_SETTINGS: usize = 64;
/// Total bytes of keys and values one plugin may store.
pub const MAX_SETTINGS_BYTES: usize = 64 * 1024;
/// Most commands one plugin may export.
pub const MAX_COMMANDS: usize = 32;
/// Longest command id, in bytes.
pub const MAX_COMMAND_ID_BYTES: usize = 64;
/// Longest command title, in bytes.
pub const MAX_COMMAND_TITLE_BYTES: usize = 160;
/// Most host actions one command result may request.
pub const MAX_COMMAND_ACTIONS: usize = 32;

/// Host-enforced resource limits.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_module_bytes: usize,
    pub max_memory_bytes: usize,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_fuel: u64,
    pub max_findings: usize,
    pub max_overlays: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_module_bytes: MAX_MODULE_BYTES,
            max_memory_bytes: MAX_MEMORY_BYTES,
            max_input_bytes: MAX_INPUT_BYTES,
            max_output_bytes: MAX_OUTPUT_BYTES,
            max_fuel: MAX_FUEL,
            max_findings: MAX_FINDINGS,
            max_overlays: MAX_OVERLAYS,
        }
    }
}

/// A plugin module the host refused to load or run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmError {
    message: String,
    /// True when the guest itself misbehaved (trap, fuel, garbage output) and
    /// the host disables it for the session.
    fatal: bool,
}

impl WasmError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            fatal: false,
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            fatal: true,
        }
    }

    /// Human-readable reason shown in Preferences and the log.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether this error disables the guest for the session.
    pub fn is_fatal(&self) -> bool {
        self.fatal
    }
}

impl fmt::Display for WasmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WasmError {}

/// One module skipped while scanning the plugin directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLoadError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for PluginLoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.message)
    }
}

/// The result of scanning a plugin directory.
#[derive(Default)]
pub struct LoadReport {
    pub plugins: Vec<Box<dyn Plugin>>,
    pub errors: Vec<PluginLoadError>,
}

/// A WASM module loaded behind the normal [`Plugin`] trait.
pub struct WasmPlugin {
    id: String,
    name: String,
    description: String,
    /// Validator test name. `ValidationError::test` is `&'static str`, so the
    /// host leaks one short string per loaded plugin instead of per finding.
    test_name: &'static str,
    /// The module file, when the plugin was loaded from disk rather than from
    /// an in-memory source. Preferences shows the trust state for a path
    /// outside the user plugin directory.
    path: Option<PathBuf>,
    /// SHA-256 of the module bytes; the identity a trust entry records.
    hash: String,
    /// Whether the trust policy allows this module to run.
    trust: ModuleTrust,
    engine: Engine,
    module: Module,
    limits: Limits,
    /// The guest's declared ABI version: `abi_version` export, or 1 when absent.
    abi_version: u32,
    /// Map modes read from the optional `map_modes` export at load.
    modes: Vec<MapMode>,
    /// Metadata problems (unknown icon, duplicate shortcut) shown in Preferences.
    problems: Vec<String>,
    /// Set once when the guest trapped, looped or returned garbage; every
    /// later call is a no-op for the rest of the session.
    disabled: Mutex<Option<String>>,
    /// The guest's private setting map, shared with every instantiation.
    settings: Arc<Mutex<BTreeMap<String, String>>>,
    /// One live instantiation kept only while a map mode is active, so the
    /// guest can hold half-drawn state between pointer events (ADR-032). It is
    /// dropped when the mode is entered or left; every other hook still gets a
    /// fresh store, and the fuel budget is reset for each event.
    map_mode_session: Mutex<Option<(Store<HostState>, Instance)>>,
    /// Log lines from `env.log`, kept newest-last in a bounded ring.
    log_lines: Arc<Mutex<Vec<PluginLogLine>>>,
}

impl WasmPlugin {
    /// Compiles `source`, which may be a WASM binary or (because wasmi is built
    /// with its `wat` feature) WAT text. Nothing touches the filesystem here.
    ///
    /// An in-memory module starts trusted: its caller already has the bytes,
    /// and [`load_dir_with_trust`] applies the allow-list when one is wanted.
    pub fn from_bytes(source: &[u8], limits: Limits) -> Result<Self, WasmError> {
        if source.len() > limits.max_module_bytes {
            return Err(WasmError::new(format!(
                "module is {} bytes, over the {} byte limit",
                source.len(),
                limits.max_module_bytes
            )));
        }
        let engine = engine();
        let module = Module::new(&engine, source)
            .map_err(|error| WasmError::new(format!("not a valid WASM module: {error}")))?;
        check_imports(&module)?;
        check_exports(&module)?;

        let mut plugin = Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            test_name: "WASM plugin",
            path: None,
            hash: sha256_hex(source),
            trust: ModuleTrust::Trusted,
            engine,
            module,
            limits,
            abi_version: 1,
            modes: Vec::new(),
            problems: Vec::new(),
            disabled: Mutex::new(None),
            settings: Arc::new(Mutex::new(BTreeMap::new())),
            map_mode_session: Mutex::new(None),
            log_lines: Arc::new(Mutex::new(Vec::new())),
        };
        let id = plugin
            .metadata("plugin_id")?
            .ok_or_else(|| WasmError::new("missing export `plugin_id`"))?;
        if id.is_empty() || id.len() > 64 {
            return Err(WasmError::new("`plugin_id` must be 1 to 64 bytes long"));
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(WasmError::new(
                "`plugin_id` may only contain ASCII letters, digits, `-`, `_` and `.`",
            ));
        }
        let name = plugin
            .metadata("plugin_name")?
            .ok_or_else(|| WasmError::new("missing export `plugin_name`"))?;
        if name.trim().is_empty() {
            return Err(WasmError::new("`plugin_name` must not be empty"));
        }
        let description = plugin.metadata("plugin_description")?.unwrap_or_default();
        let abi_version = plugin.call_noarg_i32("abi_version")?.unwrap_or(1);
        if !matches!(abi_version, 1 | 2) {
            return Err(WasmError::new(format!(
                "unsupported ABI version {abi_version} (the host speaks 1 and 2)"
            )));
        }
        plugin.abi_version = abi_version as u32;
        if plugin.abi_version >= 2 {
            let (modes, problems) = plugin.guest_map_modes()?;
            plugin.modes = modes;
            plugin.problems = problems;
        }
        plugin.test_name = Box::leak(format!("WASM plugin: {name}").into_boxed_str());
        plugin.id = id;
        plugin.name = name;
        plugin.description = description;
        Ok(plugin)
    }

    /// Reads and loads one module file.
    pub fn from_file(path: &Path, limits: Limits) -> Result<Self, WasmError> {
        let source = std::fs::read(path)
            .map_err(|error| WasmError::new(format!("could not read the module: {error}")))?;
        let mut plugin = Self::from_bytes(&source, limits)?;
        plugin.path = Some(path.to_path_buf());
        Ok(plugin)
    }

    /// The module file this plugin was loaded from, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// SHA-256 of the module bytes.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The ABI version the module declared (1 when it has no export).
    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    /// Applies a trust decision from [`TrustPolicy::evaluate`].
    pub fn set_trust(&mut self, trust: ModuleTrust) {
        self.trust = trust;
    }

    /// The trust decision currently applied to this module.
    pub fn trust(&self) -> &ModuleTrust {
        &self.trust
    }

    /// Instantiates a store with no state carried over from a previous call.
    fn instantiate(&self) -> Result<(Store<HostState>, Instance), WasmError> {
        let memory_limit = self.limits.max_memory_bytes.max(64 * 1024);
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(memory_limit)
            .table_elements(16 * 1024)
            .instances(1)
            .memories(1)
            .tables(1)
            .build();
        let state = HostState {
            plugin: self.id.clone(),
            limits: store_limits,
            logs: Vec::new(),
            settings: Arc::clone(&self.settings),
            log_lines: Arc::clone(&self.log_lines),
            scratch: 0,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let mut linker: Linker<HostState> = Linker::new(&self.engine);
        linker
            .func_wrap("env", "log", host_log)
            .map_err(|error| WasmError::new(format!("could not define `env.log`: {error}")))?;
        linker
            .func_wrap("env", "get_setting", host_get_setting)
            .map_err(|error| {
                WasmError::new(format!("could not define `env.get_setting`: {error}"))
            })?;
        linker
            .func_wrap("env", "set_setting", host_set_setting)
            .map_err(|error| {
                WasmError::new(format!("could not define `env.set_setting`: {error}"))
            })?;
        let instance = linker
            .instantiate_and_start(&mut store, &self.module)
            .map_err(|error| {
                WasmError::new(format!("could not instantiate the module: {error}"))
            })?;
        Ok((store, instance))
    }

    /// Calls a metadata export and decodes the packed string.
    fn metadata(&self, export: &'static str) -> Result<Option<String>, WasmError> {
        let (mut store, instance) = self.instantiate()?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let Ok(function) = instance.get_typed_func::<(), i64>(&store, export) else {
            return Ok(None);
        };
        let packed = function
            .call(&mut store, ())
            .map_err(|error| WasmError::new(format!("`{export}` trapped: {error}")))?;
        let bytes = read_packed(
            &store,
            &instance,
            packed,
            MAX_METADATA_BYTES,
            export,
            self.limits.max_output_bytes,
        )?;
        if bytes.is_empty() {
            return Ok(None);
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| WasmError::new(format!("`{export}` returned invalid UTF-8")))?;
        Ok(Some(text))
    }

    /// Calls an optional no-argument export returning an `i32`.
    fn call_noarg_i32(&self, export: &'static str) -> Result<Option<i32>, WasmError> {
        let (mut store, instance) = self.instantiate()?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let Ok(function) = instance.get_typed_func::<(), i32>(&store, export) else {
            return Ok(None);
        };
        let value = function
            .call(&mut store, ())
            .map_err(|error| WasmError::new(format!("`{export}` trapped: {error}")))?;
        Ok(Some(value))
    }

    /// Whether the module exports a function (checked again because a v2 guest
    /// may offer modes without an event hook).
    fn has_function_export(&self, export: &str) -> bool {
        self.module
            .exports()
            .any(|entry| entry.name() == export && entry.ty().func().is_some())
    }

    /// Reads the v2 `map_modes` metadata export.
    ///
    /// Structural JSON errors fail the load; one bad entry (unknown icon,
    /// duplicate id or shortcut) becomes a problem and is skipped, so a typo
    /// in one mode does not hide the others or panic.
    fn guest_map_modes(&self) -> Result<(Vec<MapMode>, Vec<String>), WasmError> {
        let mut problems = Vec::new();
        let (mut store, instance) = self.instantiate()?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let Ok(function) = instance.get_typed_func::<(), i64>(&store, "map_modes") else {
            return Ok((Vec::new(), problems));
        };
        let packed = function
            .call(&mut store, ())
            .map_err(|error| WasmError::new(format!("`map_modes` trapped: {error}")))?;
        let bytes = read_packed(
            &store,
            &instance,
            packed,
            self.limits.max_output_bytes,
            "map_modes",
            self.limits.max_output_bytes,
        )?;
        if bytes.is_empty() {
            return Ok((Vec::new(), problems));
        }
        let entries: Vec<GuestMapMode> = serde_json::from_slice(&bytes)
            .map_err(|error| WasmError::new(format!("map_modes returned bad JSON: {error}")))?;
        if entries.len() > MAX_MAP_MODES {
            problems.push(format!(
                "map_modes returned {} modes, over the {MAX_MAP_MODES} limit; the rest were ignored",
                entries.len()
            ));
        }
        let mut modes: Vec<MapMode> = Vec::new();
        for entry in entries.into_iter().take(MAX_MAP_MODES) {
            match self.mode_from_guest(entry, &modes) {
                Ok(mode) => modes.push(mode),
                Err(problem) => problems.push(problem),
            }
        }
        if !modes.is_empty() && !self.has_function_export("map_mode_event") {
            problems.push(
                "map_modes offered modes but the module has no `map_mode_event` export".to_owned(),
            );
            modes.clear();
        }
        Ok((modes, problems))
    }

    /// Validates one guest mode entry against the host allow-lists.
    fn mode_from_guest(
        &self,
        entry: GuestMapMode,
        accepted: &[MapMode],
    ) -> Result<MapMode, String> {
        let id = entry.id.trim().to_owned();
        if id.is_empty() || id.len() > 64 {
            return Err("a map mode id must be 1 to 64 bytes".to_owned());
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!(
                "map mode id `{id}` may only contain ASCII letters, digits, `-`, `_` and `.`"
            ));
        }
        if accepted.iter().any(|mode| mode.id == id) {
            return Err(format!("duplicate map mode id `{id}`"));
        }
        let name = entry.name.trim();
        if name.is_empty() {
            return Err(format!("map mode `{id}` has an empty name"));
        }
        let icon = entry.icon.trim().to_owned();
        if !MAP_MODE_ICONS.contains(&icon.as_str()) {
            return Err(format!(
                "map mode `{id}` names unknown icon `{icon}` (known: {})",
                MAP_MODE_ICONS.join(", ")
            ));
        }
        let shortcut = match entry.shortcut.map(|text| text.trim().to_owned()) {
            Some(text) if text.is_empty() => None,
            Some(text) => {
                if text.len() > 32
                    || !text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '+')
                {
                    return Err(format!(
                        "map mode `{id}` has an invalid shortcut `{text}`"
                    ));
                }
                if accepted.iter().any(|mode| {
                    mode.shortcut
                        .as_deref()
                        .is_some_and(|other| other.eq_ignore_ascii_case(&text))
                }) {
                    return Err(format!(
                        "map mode `{id}` reuses the shortcut `{text}` of another mode"
                    ));
                }
                Some(text)
            }
            None => None,
        };
        let cursor = entry
            .cursor
            .map(|text| text.trim().to_ascii_lowercase())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "crosshair".to_owned());
        if !MAP_MODE_CURSORS.contains(&cursor.as_str()) {
            return Err(format!(
                "map mode `{id}` names unknown cursor `{cursor}` (known: {})",
                MAP_MODE_CURSORS.join(", ")
            ));
        }
        Ok(MapMode {
            id,
            name: name.chars().take(160).collect(),
            icon,
            shortcut,
            cursor,
        })
    }

    /// Serialises the hook context, instantiates the guest, and runs one hook.
    fn run_hook(
        &self,
        export: &'static str,
        context: &PluginContext<'_>,
    ) -> Result<Vec<u8>, WasmError> {
        let input = context_json(context, self.limits.max_input_bytes).ok_or_else(|| {
            WasmError::new(format!(
                "the document is larger than the {} byte input limit",
                self.limits.max_input_bytes
            ))
        })?;
        self.call_guest(export, &input)
    }

    /// Runs the `map_overlays` hook. Unlike the other hooks it may get a
    /// trimmed document: overlays paint the current view, so a document over
    /// the input limit is reduced to what the view can show instead of
    /// failing the whole hook.
    fn run_overlay_hook(&self, context: &PluginContext<'_>) -> Result<Vec<u8>, WasmError> {
        let input = overlay_context_json(context, self.limits.max_input_bytes).ok_or_else(|| {
            WasmError::new(format!(
                "the document is larger than the {} byte input limit",
                self.limits.max_input_bytes
            ))
        })?;
        self.call_guest("map_overlays", &input)
    }

    /// Calls a `(ptr, len) -> packed` guest export with `input` as its argument.
    fn call_guest(&self, export: &'static str, input: &[u8]) -> Result<Vec<u8>, WasmError> {
        let (mut store, instance) = self
            .instantiate()
            .map_err(|error| WasmError::fatal(error.message))?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let (pointer, length) = write_guest_bytes(&mut store, &instance, input)
            .map_err(|error| WasmError::fatal(error.message))?;
        reserve_scratch(&mut store, &instance)
            .map_err(|error| WasmError::fatal(error.message))?;
        let function = instance
            .get_typed_func::<(i32, i32), i64>(&store, export)
            .map_err(|_| WasmError::new(format!("missing or mistyped export `{export}`")))?;
        let packed = function
            .call(&mut store, (pointer, length))
            .map_err(|error| WasmError::fatal(format!("`{export}` trapped: {error}")))?;
        if packed == 0 {
            return Ok(Vec::new());
        }
        read_packed(
            &store,
            &instance,
            packed,
            self.limits.max_output_bytes,
            export,
            self.limits.max_output_bytes,
        )
        .map_err(|error| WasmError::fatal(error.message))
    }

    /// Runs one map-mode event through the v2 guest and parses its answer.
    fn run_map_mode(
        &self,
        event: &MapModeEvent,
        context: &PluginContext<'_>,
    ) -> Result<MapModeResult, WasmError> {
        let input = map_mode_event_json(event, context, self.limits.max_input_bytes)
            .ok_or_else(|| WasmError::new("the map-mode event is over the input limit"))?;
        let bytes = self.call_map_mode_guest(&input)?;
        parse_map_mode_result(&bytes)
    }

    /// Calls `map_mode_event` on the live map-mode instance.
    ///
    /// Unlike the other hooks this keeps one store between events, so a guest
    /// can remember the first corner of a half-drawn building. The session is
    /// created on the first event after activation and dropped by
    /// [`Plugin::reset_map_mode`]; fuel is replenished for every event, and a
    /// trapped store is dropped instead of being reused.
    fn call_map_mode_guest(&self, input: &[u8]) -> Result<Vec<u8>, WasmError> {
        let mut session = self
            .map_mode_session
            .lock()
            .map_err(|_| WasmError::new("the map-mode session lock is poisoned"))?;
        if session.is_none() {
            let (store, instance) = self.instantiate()?;
            *session = Some((store, instance));
        }
        let result = (|| {
            let (store, instance) = session
                .as_mut()
                .ok_or_else(|| WasmError::new("the map-mode session is missing"))?;
            store
                .set_fuel(self.limits.max_fuel)
                .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
            let (pointer, length) = write_guest_bytes(store, instance, input)
                .map_err(|error| WasmError::fatal(error.message))?;
            reserve_scratch(store, instance).map_err(|error| WasmError::fatal(error.message))?;
            let function = instance
                .get_typed_func::<(i32, i32), i64>(&*store, "map_mode_event")
                .map_err(|_| WasmError::new("missing or mistyped export `map_mode_event`"))?;
            let packed = function
                .call(&mut *store, (pointer, length))
                .map_err(|error| WasmError::fatal(format!("`map_mode_event` trapped: {error}")))?;
            if packed == 0 {
                return Ok(Vec::new());
            }
            read_packed(
                &*store,
                instance,
                packed,
                self.limits.max_output_bytes,
                "map_mode_event",
                self.limits.max_output_bytes,
            )
            .map_err(|error| WasmError::fatal(error.message))
        })();
        if result.is_err() {
            *session = None;
        }
        result
    }

    /// Calls the optional `commands` export and parses its JSON array.
    fn guest_commands(&self) -> Result<Vec<PluginCommand>, WasmError> {
        let (mut store, instance) = self.instantiate()?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let Ok(function) = instance.get_typed_func::<(), i64>(&store, "commands") else {
            return Ok(Vec::new());
        };
        reserve_scratch(&mut store, &instance)?;
        let packed = function
            .call(&mut store, ())
            .map_err(|error| WasmError::new(format!("`commands` trapped: {error}")))?;
        let bytes = read_packed(
            &store,
            &instance,
            packed,
            self.limits.max_output_bytes,
            "commands",
            self.limits.max_output_bytes,
        )?;
        self.parse_commands(&bytes)
    }

    /// Runs one guest command and returns the allow-listed host actions.
    fn run_command_actions(
        &self,
        command: &str,
        context: &PluginContext<'_>,
    ) -> Result<Vec<PluginAction>, WasmError> {
        if command.is_empty() || command.len() > MAX_COMMAND_ID_BYTES {
            return Err(WasmError::new(format!(
                "command id must be 1 to {MAX_COMMAND_ID_BYTES} bytes"
            )));
        }
        let input = context_json(context, self.limits.max_input_bytes).ok_or_else(|| {
            WasmError::new(format!(
                "the document is larger than the {} byte input limit",
                self.limits.max_input_bytes
            ))
        })?;
        let (mut store, instance) = self.instantiate()?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let (id_pointer, id_length) = write_guest_bytes(&mut store, &instance, command.as_bytes())?;
        let (context_pointer, context_length) = write_guest_bytes(&mut store, &instance, &input)?;
        reserve_scratch(&mut store, &instance)?;
        let function = instance
            .get_typed_func::<(i32, i32, i32, i32), i64>(&store, "run_command")
            .map_err(|_| WasmError::new("missing or mistyped export `run_command`"))?;
        let packed = function
            .call(
                &mut store,
                (id_pointer, id_length, context_pointer, context_length),
            )
            .map_err(|error| WasmError::new(format!("`run_command` trapped: {error}")))?;
        let bytes = read_packed(
            &store,
            &instance,
            packed,
            self.limits.max_output_bytes,
            "run_command",
            self.limits.max_output_bytes,
        )?;
        parse_actions(&bytes)
    }

    fn parse_findings(&self, bytes: &[u8]) -> Result<Vec<ValidationError>, WasmError> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let findings: Vec<GuestFinding> = serde_json::from_slice(bytes)
            .map_err(|error| WasmError::fatal(format!("validate returned bad JSON: {error}")))?;
        if findings.len() > self.limits.max_findings {
            return Err(WasmError::new(format!(
                "validate returned {} findings, over the {} limit",
                findings.len(),
                self.limits.max_findings
            )));
        }
        Ok(findings
            .into_iter()
            .filter(|finding| !finding.message.trim().is_empty())
            .map(|finding| ValidationError {
                test: self.test_name,
                message: truncate(finding.message, 2048),
                description: finding
                    .description
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| truncate(text, 2048)),
                severity: severity(finding.severity.as_deref()),
                primitives: finding
                    .primitives
                    .into_iter()
                    .filter_map(|primitive| primitive.into_primitive())
                    .collect(),
                fixes: Vec::new(),
            })
            .collect())
    }

    fn parse_overlays(&self, bytes: &[u8]) -> Result<Vec<MapOverlay>, WasmError> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let overlays: Vec<GuestOverlay> = serde_json::from_slice(bytes)
            .map_err(|error| WasmError::fatal(format!("map_overlays returned bad JSON: {error}")))?;
        if overlays.len() > self.limits.max_overlays {
            return Err(WasmError::new(format!(
                "map_overlays returned {} overlays, over the {} limit",
                overlays.len(),
                self.limits.max_overlays
            )));
        }
        Ok(overlays
            .into_iter()
            .filter_map(GuestOverlay::into_overlay)
            .collect())
    }

    fn parse_commands(&self, bytes: &[u8]) -> Result<Vec<PluginCommand>, WasmError> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let commands: Vec<GuestCommand> = serde_json::from_slice(bytes)
            .map_err(|error| WasmError::fatal(format!("commands returned bad JSON: {error}")))?;
        if commands.len() > MAX_COMMANDS {
            return Err(WasmError::new(format!(
                "commands returned {} entries, over the {MAX_COMMANDS} limit",
                commands.len()
            )));
        }
        let mut out = Vec::with_capacity(commands.len());
        for command in commands {
            let id = command.id.trim().to_owned();
            if id.is_empty() || id.len() > MAX_COMMAND_ID_BYTES {
                return Err(WasmError::new(format!(
                    "a command id must be 1 to {MAX_COMMAND_ID_BYTES} bytes"
                )));
            }
            if !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err(WasmError::new(
                    "a command id may only contain ASCII letters, digits, `-`, `_` and `.`",
                ));
            }
            let title = truncate(command.title.trim().to_owned(), MAX_COMMAND_TITLE_BYTES);
            if title.is_empty() {
                return Err(WasmError::new("a command title must not be empty"));
            }
            let shortcut = command
                .shortcut
                .map(|text| truncate(text.trim().to_owned(), 32))
                .filter(|text| !text.is_empty());
            out.push(PluginCommand {
                id,
                title,
                shortcut,
            });
        }
        Ok(out)
    }

    fn warn(&self, export: &str, error: &WasmError) {
        eprintln!("warning: WASM plugin {} `{export}`: {error}", self.id);
        if error.is_fatal() {
            self.disable(&format!("`{export}`: {error}"));
        }
    }

    /// Disables the guest for the rest of the session, keeping the first
    /// reason. The reason is also written to the plugin log ring so the GUI
    /// can show it in the status bar and the log panel.
    fn disable(&self, reason: &str) {
        let first = match self.disabled.lock() {
            Ok(mut slot) => {
                if slot.is_some() {
                    false
                } else {
                    *slot = Some(reason.to_owned());
                    true
                }
            }
            Err(_) => false,
        };
        if !first {
            return;
        }
        let message = format!("disabled for this session: {reason}");
        eprintln!("warning: WASM plugin {} {message}", self.id);
        let timestamp_millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        if let Ok(mut ring) = self.log_lines.lock() {
            if ring.len() >= MAX_LOG_LINES_KEPT {
                ring.remove(0);
            }
            ring.push(PluginLogLine {
                plugin_id: self.id.clone(),
                level: "error".to_owned(),
                message,
                timestamp_millis,
            });
        }
    }

    /// A disabled guest runs no export any more.
    fn is_disabled(&self) -> bool {
        self.disabled
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(true)
    }
}

impl Plugin for WasmPlugin {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn source_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn content_hash(&self) -> Option<&str> {
        Some(&self.hash)
    }

    fn is_trusted(&self) -> bool {
        self.trust.is_trusted()
    }

    fn trust_reason(&self) -> Option<&str> {
        self.trust.reason()
    }

    fn validate(&self, data: &DataSet) -> Vec<ValidationError> {
        self.validate_with(&PluginContext::new(data))
    }

    fn validate_with(&self, context: &PluginContext<'_>) -> Vec<ValidationError> {
        if self.is_disabled() {
            return Vec::new();
        }
        match self.run_hook("validate", context) {
            Ok(bytes) => match self.parse_findings(&bytes) {
                Ok(findings) => findings,
                Err(error) => {
                    self.warn("validate", &error);
                    Vec::new()
                }
            },
            Err(error) => {
                self.warn("validate", &error);
                Vec::new()
            }
        }
    }

    fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> {
        self.map_overlays_with(&PluginContext::new(data))
    }

    fn map_overlays_with(&self, context: &PluginContext<'_>) -> Vec<MapOverlay> {
        if self.is_disabled() {
            return Vec::new();
        }
        match self.run_overlay_hook(context) {
            Ok(bytes) => match self.parse_overlays(&bytes) {
                Ok(overlays) => overlays,
                Err(error) => {
                    self.warn("map_overlays", &error);
                    Vec::new()
                }
            },
            Err(error) => {
                self.warn("map_overlays", &error);
                Vec::new()
            }
        }
    }

    fn commands(&self) -> Vec<PluginCommand> {
        if self.is_disabled() {
            return Vec::new();
        }
        match self.guest_commands() {
            Ok(commands) => commands,
            Err(error) => {
                self.warn("commands", &error);
                Vec::new()
            }
        }
    }

    fn run_command(&self, command: &str, context: &PluginContext<'_>) -> Vec<PluginAction> {
        if self.is_disabled() {
            return Vec::new();
        }
        match self.run_command_actions(command, context) {
            Ok(actions) => actions,
            Err(error) => {
                self.warn("run_command", &error);
                Vec::new()
            }
        }
    }

    fn map_modes(&self) -> Vec<MapMode> {
        if self.is_disabled() {
            return Vec::new();
        }
        self.modes.clone()
    }

    fn map_mode_event(
        &self,
        event: &MapModeEvent,
        context: &PluginContext<'_>,
    ) -> MapModeResult {
        if self.is_disabled() {
            return MapModeResult::default();
        }
        match self.run_map_mode(event, context) {
            Ok(result) => result,
            Err(error) => {
                self.warn("map_mode_event", &error);
                // The host refuses the whole event; the status line says why
                // and the guest stays loaded unless the error was fatal.
                MapModeResult {
                    ops: Vec::new(),
                    status: Some(format!("Plugin map mode refused the event: {error}")),
                    consumed: true,
                    preview: None,
                    cursor_angle: None,
                }
            }
        }
    }

    fn reset_map_mode(&self) {
        if let Ok(mut session) = self.map_mode_session.lock() {
            *session = None;
        }
    }

    fn plugin_problems(&self) -> Vec<String> {
        self.problems.clone()
    }

    fn disabled_reason(&self) -> Option<String> {
        self.disabled.lock().ok().and_then(|slot| slot.clone())
    }

    fn plugin_settings(&self) -> BTreeMap<String, String> {
        self.settings
            .lock()
            .map(|settings| settings.clone())
            .unwrap_or_default()
    }

    fn restore_plugin_settings(&self, settings: &BTreeMap<String, String>) {
        if let Ok(mut store) = self.settings.lock() {
            store.clear();
            for (key, value) in settings {
                if key.is_empty()
                    || key.len() > MAX_SETTING_KEY_BYTES
                    || value.len() > MAX_SETTING_VALUE_BYTES
                    || store.len() >= MAX_SETTINGS
                {
                    continue;
                }
                let used: usize = store
                    .iter()
                    .map(|(key, value)| key.len() + value.len())
                    .sum();
                if used + key.len() + value.len() > MAX_SETTINGS_BYTES {
                    continue;
                }
                store.insert(key.clone(), value.clone());
            }
        }
    }

    fn set_plugin_setting(&self, key: &str, value: &str) -> bool {
        if key.is_empty() || key.len() > MAX_SETTING_KEY_BYTES || value.len() > MAX_SETTING_VALUE_BYTES
        {
            return false;
        }
        let Ok(mut store) = self.settings.lock() else {
            return false;
        };
        if !store.contains_key(key) && store.len() >= MAX_SETTINGS {
            return false;
        }
        let used: usize = store
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum();
        let replaced = store.get(key).map(String::len).unwrap_or(0);
        if used - replaced + key.len() + value.len() > MAX_SETTINGS_BYTES {
            return false;
        }
        store.insert(key.to_owned(), value.to_owned());
        true
    }

    fn take_log(&self) -> Vec<PluginLogLine> {
        self.log_lines
            .lock()
            .map(|mut lines| std::mem::take(&mut *lines))
            .unwrap_or_default()
    }
}

/// The user's plugin directory, ignoring `ROSM_PLUGINS_DIR`:
/// `$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`.
///
/// This is the trusted location the trust policy compares a loaded module's
/// path against; a guest elsewhere needs an allow-list entry.
pub fn user_plugins_dir() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("rosm").join("plugins"))
}

/// The default plugin directory: `ROSM_PLUGINS_DIR`, else [`user_plugins_dir`].
pub fn default_plugins_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(PLUGINS_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    user_plugins_dir()
}

/// Loads every `.wasm` (or `.wat`) file in `dir`.
///
/// A missing directory is not an error. A bad module is skipped and reported
/// in [`LoadReport::errors`] with the path and reason; duplicate ids keep the
/// first file and report the second. Every module starts trusted; the GUI uses
/// [`load_dir_with_trust`] so the allow-list decides.
pub fn load_dir(dir: &Path, limits: Limits) -> LoadReport {
    load_dir_with_trust(dir, limits, &mut TrustPolicy::permissive())
}

/// Loads every module in `dir` and applies `policy` to each one.
///
/// Modules the policy refuses stay in the report so Preferences can show their
/// SHA-256 and the reason; the registry never starts them until they are
/// trusted. A path whose recorded hash no longer matches is revoked inside the
/// policy, so persisting `policy.store()` after this call drops the stale trust.
pub fn load_dir_with_trust(
    dir: &Path,
    limits: Limits,
    policy: &mut TrustPolicy,
) -> LoadReport {
    let mut report = LoadReport::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return report,
        Err(error) => {
            report.errors.push(PluginLoadError {
                path: dir.to_path_buf(),
                message: format!("could not read the plugin directory: {error}"),
            });
            return report;
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("wasm") || extension.eq_ignore_ascii_case("wat")
                })
        })
        .collect();
    paths.sort();
    let mut ids = BTreeSet::new();
    for path in paths {
        match WasmPlugin::from_file(&path, limits.clone()) {
            Ok(mut plugin) => {
                let id = plugin.id().to_owned();
                if !ids.insert(id.clone()) {
                    report.errors.push(PluginLoadError {
                        path,
                        message: format!("duplicate plugin id `{id}`"),
                    });
                    continue;
                }
                plugin.set_trust(policy.evaluate(&path, plugin.hash()));
                report.plugins.push(Box::new(plugin));
            }
            Err(error) => {
                eprintln!("warning: skipping WASM plugin {}: {error}", path.display());
                report.errors.push(PluginLoadError {
                    path,
                    message: error.message().to_owned(),
                });
            }
        }
    }
    report
}

fn engine() -> Engine {
    let mut config = Config::default();
    config.consume_fuel(true);
    // Memory64 and SIMD are compiled out by the feature set, so guests stay on
    // the portable 32-bit core the ABI documents.
    Engine::new(&config)
}

struct HostState {
    plugin: String,
    limits: StoreLimits,
    logs: Vec<String>,
    /// The plugin's setting map; shared with the `WasmPlugin` handle.
    settings: Arc<Mutex<BTreeMap<String, String>>>,
    /// The plugin's log ring; shared with the `WasmPlugin` handle.
    log_lines: Arc<Mutex<Vec<PluginLogLine>>>,
    /// Guest buffer reserved for `get_setting` results, or `0` when the host
    /// did not reserve one for this call.
    scratch: u32,
}

/// Copies at most `maximum` bytes at `pointer` out of guest memory.
fn read_guest(
    caller: &Caller<'_, HostState>,
    memory: &Memory,
    pointer: i32,
    length: i32,
    maximum: usize,
) -> Option<Vec<u8>> {
    if pointer < 0 || length < 0 {
        return None;
    }
    let length = (length as usize).min(maximum);
    let mut bytes = vec![0u8; length];
    memory.read(caller, pointer as usize, &mut bytes).ok()?;
    Some(bytes)
}

fn host_log(mut caller: Caller<'_, HostState>, level: i32, pointer: i32, length: i32) {
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        return;
    };
    let Some(bytes) = read_guest(&caller, &memory, pointer, length, MAX_LOG_BYTES) else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);
    let label = match level {
        0 => "debug",
        2 => "error",
        3 => "warn",
        _ => "info",
    };
    let plugin = caller.data().plugin.clone();
    let timestamp_millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let state = caller.data_mut();
    if state.logs.len() < MAX_LOG_LINES {
        eprintln!("wasm plugin {plugin} [{label}]: {text}");
        state.logs.push(format!("[{label}] {text}"));
    }
    if let Ok(mut ring) = state.log_lines.lock() {
        if ring.len() >= MAX_LOG_LINES_KEPT {
            ring.remove(0);
        }
        ring.push(PluginLogLine {
            plugin_id: plugin,
            level: label.to_owned(),
            message: text.chars().take(MAX_LOG_BYTES).collect(),
            timestamp_millis,
        });
    }
}

/// `env.get_setting(key_ptr, key_len) -> (ptr << 32) | len`.
///
/// The value is copied into the scratch buffer the host reserved with the
/// guest's own `alloc` before the call, so the guest reads it back from its
/// linear memory. An unknown key returns an empty string, and a call without a
/// reserved buffer returns `0`.
fn host_get_setting(mut caller: Caller<'_, HostState>, key_pointer: i32, key_length: i32) -> i64 {
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        return 0;
    };
    let Some(key) = read_guest(
        &caller,
        &memory,
        key_pointer,
        key_length,
        MAX_SETTING_KEY_BYTES,
    ) else {
        return 0;
    };
    let Ok(key) = String::from_utf8(key) else {
        return 0;
    };
    let scratch = caller.data().scratch;
    if scratch == 0 {
        return 0;
    }
    let value = caller
        .data()
        .settings
        .lock()
        .ok()
        .and_then(|settings| settings.get(&key).cloned())
        .unwrap_or_default();
    let value = value.as_bytes();
    if value.len() > MAX_SETTING_VALUE_BYTES {
        return 0;
    }
    if memory.write(&mut caller, scratch as usize, value).is_err() {
        return 0;
    }
    ((scratch as u64) << 32 | value.len() as u64) as i64
}

/// `env.set_setting(key_ptr, key_len, val_ptr, val_len) -> i32`.
///
/// Returns `0` when the value was stored and `1` when it was rejected (an
/// empty or oversized key, a value over the caps, or the plugin's quota).
fn host_set_setting(
    caller: Caller<'_, HostState>,
    key_pointer: i32,
    key_length: i32,
    value_pointer: i32,
    value_length: i32,
) -> i32 {
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        return 1;
    };
    let Some(key) = read_guest(
        &caller,
        &memory,
        key_pointer,
        key_length,
        MAX_SETTING_KEY_BYTES,
    ) else {
        return 1;
    };
    let Some(value) = read_guest(
        &caller,
        &memory,
        value_pointer,
        value_length,
        MAX_SETTING_VALUE_BYTES,
    ) else {
        return 1;
    };
    let (Ok(key), Ok(value)) = (String::from_utf8(key), String::from_utf8(value)) else {
        return 1;
    };
    if key.is_empty() {
        return 1;
    }
    let Ok(mut settings) = caller.data().settings.lock() else {
        return 1;
    };
    if !settings.contains_key(&key) && settings.len() >= MAX_SETTINGS {
        return 1;
    }
    let used: usize = settings
        .iter()
        .map(|(key, value)| key.len() + value.len())
        .sum();
    let replaced = settings.get(&key).map(|value| value.len()).unwrap_or(0);
    if used - replaced + key.len() + value.len() > MAX_SETTINGS_BYTES {
        return 1;
    }
    settings.insert(key, value);
    0
}

fn memory(store: &Store<HostState>, instance: &Instance) -> Result<Memory, WasmError> {
    instance
        .get_export(store, "memory")
        .and_then(Extern::into_memory)
        .ok_or_else(|| WasmError::new("missing exported `memory`"))
}

/// Allocates `bytes.len()` in the guest and writes them there.
fn write_guest_bytes(
    store: &mut Store<HostState>,
    instance: &Instance,
    bytes: &[u8],
) -> Result<(i32, i32), WasmError> {
    let alloc = instance
        .get_typed_func::<i32, i32>(&*store, "alloc")
        .map_err(|_| WasmError::new("missing or mistyped export `alloc`"))?;
    let length = i32::try_from(bytes.len())
        .map_err(|_| WasmError::new("input does not fit in a WASM i32 length"))?;
    let pointer = alloc
        .call(&mut *store, length)
        .map_err(|error| WasmError::new(format!("`alloc` trapped: {error}")))?;
    if pointer < 0 {
        return Err(WasmError::new("`alloc` returned a negative pointer"));
    }
    let memory = memory(store, instance)?;
    memory
        .write(store, pointer as usize, bytes)
        .map_err(|error| WasmError::new(format!("could not write the input: {error}")))?;
    Ok((pointer, length))
}

/// Reserves the guest buffer `get_setting` copies a value into.
///
/// The allocation goes through the guest's own `alloc`, so the buffer is
/// inside the memory the store limiter already bounds. A guest without an
/// `alloc` export could not be loaded anyway.
fn reserve_scratch(store: &mut Store<HostState>, instance: &Instance) -> Result<(), WasmError> {
    let alloc = instance
        .get_typed_func::<i32, i32>(&*store, "alloc")
        .map_err(|_| WasmError::new("missing or mistyped export `alloc`"))?;
    let pointer = alloc
        .call(&mut *store, MAX_SETTING_VALUE_BYTES as i32)
        .map_err(|error| WasmError::new(format!("`alloc` trapped: {error}")))?;
    if pointer < 0 {
        return Err(WasmError::new("`alloc` returned a negative pointer"));
    }
    store.data_mut().scratch = pointer as u32;
    Ok(())
}

/// Decodes the packed `(ptr << 32) | len` result and copies the bytes out.
fn read_packed(
    store: &Store<HostState>,
    instance: &Instance,
    packed: i64,
    maximum: usize,
    export: &str,
    output_limit: usize,
) -> Result<Vec<u8>, WasmError> {
    if packed < 0 {
        return Err(WasmError::new(format!("`{export}` returned {packed}")));
    }
    let raw = packed as u64;
    let pointer = (raw >> 32) as usize;
    let length = (raw & 0xffff_ffff) as usize;
    if length == 0 {
        return Ok(Vec::new());
    }
    if length > maximum.min(output_limit) {
        return Err(WasmError::new(format!(
            "`{export}` returned {length} bytes, over the {maximum} byte limit"
        )));
    }
    let memory = memory(store, instance)?;
    let size = memory.data_size(store);
    if pointer > size || length > size - pointer {
        return Err(WasmError::new(format!(
            "`{export}` returned an out-of-bounds buffer ({pointer}+{length} > {size})"
        )));
    }
    let mut bytes = vec![0u8; length];
    memory
        .read(store, pointer, &mut bytes)
        .map_err(|error| WasmError::new(format!("could not read `{export}` output: {error}")))?;
    Ok(bytes)
}

fn check_imports(module: &Module) -> Result<(), WasmError> {
    for import in module.imports() {
        let allowed = import.module() == "env"
            && match import.name() {
                "log" => import.ty().func().is_some_and(|ty| {
                    ty.params() == [ValType::I32, ValType::I32, ValType::I32]
                        && ty.results().is_empty()
                }),
                "get_setting" => import.ty().func().is_some_and(|ty| {
                    ty.params() == [ValType::I32, ValType::I32] && ty.results() == [ValType::I64]
                }),
                "set_setting" => import.ty().func().is_some_and(|ty| {
                    ty.params() == [ValType::I32, ValType::I32, ValType::I32, ValType::I32]
                        && ty.results() == [ValType::I32]
                }),
                _ => false,
            };
        if !allowed {
            return Err(WasmError::new(format!(
                "unsupported import `{}::{}` (the host only provides `env.log`, \
                 `env.get_setting` and `env.set_setting`)",
                import.module(),
                import.name()
            )));
        }
    }
    Ok(())
}

fn check_exports(module: &Module) -> Result<(), WasmError> {
    let export = |name: &str| {
        module
            .exports()
            .find(|export| export.name() == name)
            .map(|export| export.ty().clone())
    };
    if !matches!(export("memory"), Some(ExternType::Memory(_))) {
        return Err(WasmError::new("missing exported linear `memory`"));
    }
    for (name, params, results) in [
        ("plugin_id", &[][..], &[ValType::I64][..]),
        ("plugin_name", &[][..], &[ValType::I64][..]),
        ("plugin_description", &[][..], &[ValType::I64][..]),
        (
            "validate",
            &[ValType::I32, ValType::I32][..],
            &[ValType::I64][..],
        ),
        (
            "map_overlays",
            &[ValType::I32, ValType::I32][..],
            &[ValType::I64][..],
        ),
        ("commands", &[][..], &[ValType::I64][..]),
        (
            "run_command",
            &[ValType::I32, ValType::I32, ValType::I32, ValType::I32][..],
            &[ValType::I64][..],
        ),
        ("abi_version", &[][..], &[ValType::I32][..]),
        ("map_modes", &[][..], &[ValType::I64][..]),
        (
            "map_mode_event",
            &[ValType::I32, ValType::I32][..],
            &[ValType::I64][..],
        ),
        ("alloc", &[ValType::I32][..], &[ValType::I32][..]),
    ] {
        let function = match export(name) {
            Some(ExternType::Func(function)) => function,
            Some(_) => {
                return Err(WasmError::new(format!("export `{name}` is not a function")));
            }
            None if matches!(
                name,
                "plugin_description"
                    | "commands"
                    | "run_command"
                    | "abi_version"
                    | "map_modes"
                    | "map_mode_event"
            ) => continue,
            None => {
                return Err(WasmError::new(format!(
                    "missing exported function `{name}`"
                )));
            }
        };
        if function.params() != params || function.results() != results {
            return Err(WasmError::new(format!(
                "export `{name}` has the wrong signature (expected {params:?} -> {results:?})"
            )));
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct GuestFinding {
    #[serde(default)]
    message: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    primitives: Vec<GuestPrimitive>,
}

#[derive(serde::Deserialize)]
struct GuestPrimitive {
    #[serde(rename = "type")]
    kind: String,
    id: i64,
}

impl GuestPrimitive {
    fn into_primitive(self) -> Option<Primitive> {
        match self.kind.to_ascii_lowercase().as_str() {
            "node" => Some(Primitive::Node(self.id)),
            "way" => Some(Primitive::Way(self.id)),
            "relation" => Some(Primitive::Relation(self.id)),
            _ => None,
        }
    }
}

#[derive(serde::Deserialize)]
struct GuestCommand {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    shortcut: Option<String>,
}

/// One entry of the v2 `map_modes` JSON array.
#[derive(serde::Deserialize)]
struct GuestMapMode {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    shortcut: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
}

/// The v2 `map_mode_event` answer.
#[derive(serde::Deserialize)]
struct GuestMapModeResult {
    #[serde(default)]
    ops: Vec<GuestMapModeOp>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    consumed: bool,
    /// Kept as raw JSON so a malformed preview is a semantic refusal of this
    /// event (ABI v2.2), not a fatal parse error that disables the guest.
    #[serde(default)]
    preview: Option<serde_json::Value>,
    /// Rotation of the mode's cursor sprite in degrees (ABI v2.3).
    #[serde(default)]
    cursor_angle: Option<f64>,
}

/// One edit op. An unknown `op` fails to deserialize, so a garbage answer is
/// rejected as a whole instead of half-applied.
#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum GuestMapModeOp {
    AddNode {
        lat: f64,
        lon: f64,
        #[serde(default)]
        tags: BTreeMap<String, String>,
        /// ABI v2.4: name the created node for later ops.
        #[serde(default, rename = "as")]
        as_ref: Option<String>,
    },
    AddWay {
        nodes: Vec<GuestWayNode>,
        #[serde(default)]
        tags: BTreeMap<String, String>,
        /// ABI v2.1: select the way the host creates (its id is unknown here).
        #[serde(default)]
        select: bool,
        /// ABI v2.4: name the created way for later ops.
        #[serde(default, rename = "as")]
        as_ref: Option<String>,
    },
    /// ABI v2.2: insert a node into a way segment and optionally name it.
    InsertNode {
        way: i64,
        lat: f64,
        lon: f64,
        #[serde(default, rename = "as")]
        as_ref: Option<String>,
    },
    SetTags {
        #[serde(rename = "type")]
        kind: String,
        id: i64,
        #[serde(default)]
        tags: BTreeMap<String, String>,
    },
    /// ABI v2.4: add one relation membership.
    AddMember {
        relation: i64,
        #[serde(rename = "type")]
        kind: String,
        id: GuestMapId,
        #[serde(default)]
        role: String,
    },
    /// ABI v2.4: remove one relation membership.
    RemoveMember {
        relation: i64,
        #[serde(rename = "type")]
        kind: String,
        id: GuestMapId,
        #[serde(default)]
        role: String,
    },
    /// ABI v2.4: delete one primitive.
    Delete {
        #[serde(rename = "type")]
        kind: String,
        id: GuestMapId,
    },
    Select {
        #[serde(rename = "type")]
        kind: String,
        id: i64,
    },
    ClearSelection,
    Message {
        #[serde(default)]
        text: String,
    },
}

/// A membership/delete op id: a number or a ref name (ABI v2.4).
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum GuestMapId {
    Number(i64),
    Ref {
        #[serde(rename = "ref")]
        reference: String,
    },
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum GuestWayNode {
    Id(i64),
    New { lat: f64, lon: f64 },
    /// ABI v2.2: the node an earlier `insert_node` named with `as`.
    Ref { #[serde(rename = "ref")] reference: String },
}

#[derive(serde::Deserialize)]
struct GuestActionList {
    #[serde(default)]
    actions: Vec<GuestAction>,
}

/// The host-action allow-list. An unknown `action` fails to deserialize, so
/// the whole result is rejected instead of silently doing something else.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum GuestAction {
    Zoom { bbox: GuestBounds },
    Select { ids: Vec<GuestId> },
    Message { text: String },
    Status { text: String },
}

#[derive(serde::Deserialize)]
struct GuestBounds {
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
}

#[derive(serde::Deserialize)]
struct GuestId {
    #[serde(rename = "type")]
    kind: String,
    id: i64,
}

/// Parses the command result and keeps only the allow-listed host actions.
fn parse_actions(bytes: &[u8]) -> Result<Vec<PluginAction>, WasmError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let list: GuestActionList = serde_json::from_slice(bytes)
        .map_err(|error| WasmError::fatal(format!("run_command returned bad JSON: {error}")))?;
    if list.actions.len() > MAX_COMMAND_ACTIONS {
        return Err(WasmError::new(format!(
            "run_command returned {} actions, over the {MAX_COMMAND_ACTIONS} limit",
            list.actions.len()
        )));
    }
    let mut out = Vec::with_capacity(list.actions.len());
    for action in list.actions {
        match action {
            GuestAction::Zoom { bbox } => {
                if !valid_lat_lon(bbox.min_lat, bbox.min_lon)
                    || !valid_lat_lon(bbox.max_lat, bbox.max_lon)
                    || bbox.min_lat > bbox.max_lat
                    || bbox.min_lon > bbox.max_lon
                {
                    return Err(WasmError::new("zoom action has an invalid bounding box"));
                }
                out.push(PluginAction::ZoomToBounds(crate::model::Bounds {
                    min_lat: bbox.min_lat,
                    min_lon: bbox.min_lon,
                    max_lat: bbox.max_lat,
                    max_lon: bbox.max_lon,
                }));
            }
            GuestAction::Select { ids } => {
                let primitives: Vec<EditorPrimitive> = ids
                    .into_iter()
                    .filter_map(|id| match id.kind.to_ascii_lowercase().as_str() {
                        "node" => Some(EditorPrimitive::Node(id.id)),
                        "way" => Some(EditorPrimitive::Way(id.id)),
                        "relation" => Some(EditorPrimitive::Relation(id.id)),
                        _ => None,
                    })
                    .take(10_000)
                    .collect();
                out.push(PluginAction::Select(primitives));
            }
            GuestAction::Message { text } => {
                out.push(PluginAction::Message(truncate(text, 512)));
            }
            GuestAction::Status { text } => {
                out.push(PluginAction::Status(truncate(text, 1024)));
            }
        }
    }
    Ok(out)
}

/// Serialises the geometry of the selected primitives for a map-mode event.
///
/// The `selection` ids alone are not enough to align an edit to a selected way,
/// so this adds `{"nodes":[{id,lat,lon}],"ways":[{id,nodes:[...]}]}`. The cap
/// counts node entries across selected nodes and the nodes of selected ways:
/// the first [`MAX_MAP_MODE_SELECTION_NODES`] are sent and `truncated` is set
/// when anything did not fit. A way whose node list is cut still reports its
/// id with the prefix that fit, so a guest can see what it got.
fn selection_geometry_json(context: &PluginContext<'_>) -> String {
    let number = |value: f64| {
        serde_json::Number::from_f64(value)
            .map(|number| number.to_string())
            .unwrap_or_else(|| "null".to_owned())
    };
    let mut entries = 0usize;
    let mut truncated = false;
    let mut nodes = Vec::new();
    let mut ways = Vec::new();
    for selected in &context.selection {
        match selected.primitive {
            crate::editor::Primitive::Node(id) => {
                let Some(node) = context.data.nodes.get(&id) else {
                    continue;
                };
                if entries >= MAX_MAP_MODE_SELECTION_NODES {
                    truncated = true;
                    continue;
                }
                nodes.push(format!(
                    "{{\"id\":{id},\"lat\":{},\"lon\":{}}}",
                    number(node.lat),
                    number(node.lon)
                ));
                entries += 1;
            }
            crate::editor::Primitive::Way(id) => {
                let Some(way) = context.data.ways.get(&id) else {
                    continue;
                };
                let mut way_nodes = Vec::new();
                for node_id in &way.nodes {
                    if entries >= MAX_MAP_MODE_SELECTION_NODES {
                        truncated = true;
                        break;
                    }
                    let Some(node) = context.data.nodes.get(node_id) else {
                        continue;
                    };
                    way_nodes.push(format!(
                        "{{\"id\":{node_id},\"lat\":{},\"lon\":{}}}",
                        number(node.lat),
                        number(node.lon)
                    ));
                    entries += 1;
                }
                if !way_nodes.is_empty() {
                    ways.push(format!(
                        "{{\"id\":{id},\"nodes\":[{}]}}",
                        way_nodes.join(",")
                    ));
                }
            }
            crate::editor::Primitive::Relation(_) => {}
        }
    }
    format!(
        "\"selection_geometry\":{{\"nodes\":[{}],\"ways\":[{}]{}}}",
        nodes.join(","),
        ways.join(","),
        if truncated { ",\"truncated\":true" } else { "" },
    )
}

/// Serialises the address nodes of the current view (ABI v2.4).
///
/// Only nodes carrying `addr:housenumber` are address nodes; deleted nodes
/// are skipped, and when the host knows the viewport only nodes inside it are
/// sent (the active layer is the visible one). At most [`MAX_ADDRESS_NODES`]
/// nodes are listed, each with its tags and up to [`MAX_ADDRESS_NODE_PARENTS`]
/// parent relation memberships (relation id and role), so a guest can move the
/// address onto a new building and delete the node in the same op list.
fn address_nodes_json(context: &PluginContext<'_>) -> String {
    let number = |value: f64| {
        if value.is_finite() {
            serde_json::Number::from_f64(value)
                .map(|number| number.to_string())
                .unwrap_or_else(|| "null".to_owned())
        } else {
            "null".to_owned()
        }
    };
    let data = context.data;
    // One pass over the relations builds every node's parent list, instead of
    // scanning the whole relation set once per address node.
    let mut parents_by_node: std::collections::HashMap<i64, Vec<(i64, &str)>> =
        std::collections::HashMap::new();
    for relation in data.relations.values() {
        if relation.deleted {
            continue;
        }
        for member in &relation.members {
            if member.kind != "node" {
                continue;
            }
            let parents = parents_by_node.entry(member.id).or_default();
            if parents.len() < MAX_ADDRESS_NODE_PARENTS {
                parents.push((relation.id, member.role.as_str()));
            }
        }
    }
    let mut entries = Vec::new();
    for node in data.nodes.values() {
        if entries.len() >= MAX_ADDRESS_NODES {
            break;
        }
        if node.deleted || !node.tags.contains_key("addr:housenumber") {
            continue;
        }
        if let Some(viewport) = context.viewport
            && !viewport.contains(node.lon, node.lat)
        {
            continue;
        }
        let tags = serde_json::to_string(&tags_json(&node.tags)).unwrap_or_else(|_| "{}".to_owned());
        let mut parents = Vec::new();
        for (relation, role) in parents_by_node.get(&node.id).map(Vec::as_slice).unwrap_or_default() {
            let role = serde_json::to_string(role).unwrap_or_else(|_| "\"\"".to_owned());
            parents.push(format!("{{\"relation\":{relation},\"role\":{role}}}"));
        }
        entries.push(format!(
            "{{\"id\":{},\"lat\":{},\"lon\":{},\"tags\":{tags},\"parents\":[{}]}}",
            node.id,
            number(node.lat),
            number(node.lon),
            parents.join(","),
        ));
    }
    format!("\"address_nodes\":[{}]", entries.join(","))
}

/// Serialises one map-mode event for the guest.
///
/// The field order is fixed (`kind` first) so a small WAT guest can branch on
/// the kind byte without a JSON parser, the same trick the hook prologue uses.
/// The document counts and the selection ids come from `context`, the active
/// layer the event runs against.
fn map_mode_event_json(
    event: &MapModeEvent,
    context: &PluginContext<'_>,
    limit: usize,
) -> Option<Vec<u8>> {
    let number = |value: f64| {
        if value.is_finite() {
            serde_json::Number::from_f64(value)
                .map(|number| number.to_string())
                .unwrap_or_else(|| "null".to_owned())
        } else {
            "null".to_owned()
        }
    };
    let (lat, lon) = match event.position {
        Some((lat, lon)) => (number(lat), number(lon)),
        None => ("null".to_owned(), "null".to_owned()),
    };
    let hover = match event.hover {
        None => "null".to_owned(),
        Some(HoverTarget::Node { id, lat, lon }) => format!(
            "{{\"kind\":\"node\",\"id\":{id},\"lat\":{},\"lon\":{}}}",
            number(lat),
            number(lon)
        ),
        Some(HoverTarget::Way {
            id,
            segment,
            lat,
            lon,
        }) => format!(
            "{{\"kind\":\"way\",\"id\":{id},\"segment\":{segment},\"lat\":{},\"lon\":{}}}",
            number(lat),
            number(lon)
        ),
    };
    let screen_x = number(event.screen.0 as f64);
    let screen_y = number(event.screen.1 as f64);
    let size_w = number(event.size.0.max(0.0) as f64);
    let size_h = number(event.size.1.max(0.0) as f64);
    let mode = serde_json::to_string(&event.mode).ok()?;
    // ABI v2.3: the key fields come right after `kind`, so a tiny guest can
    // branch on the kind byte and then read the key byte without a parser.
    let key = match (&event.key, event.kind) {
        (Some(key), MapModeEventKind::Key) => format!(
            "\"key\":{},\"alt\":{},\"ctrl\":{},\"shift\":{},\"repeat\":{},",
            serde_json::to_string(key).ok()?,
            event.modifiers.alt,
            event.modifiers.ctrl,
            event.modifiers.shift,
            event.repeat,
        ),
        _ => String::new(),
    };
    let mut nodes = Vec::new();
    let mut ways = Vec::new();
    let mut relations = Vec::new();
    for selected in &context.selection {
        match selected.primitive {
            crate::editor::Primitive::Node(id) => nodes.push(id.to_string()),
            crate::editor::Primitive::Way(id) => ways.push(id.to_string()),
            crate::editor::Primitive::Relation(id) => relations.push(id.to_string()),
        }
    }
    let geometry = selection_geometry_json(context);
    let address_nodes = address_nodes_json(context);
    let json = format!(
        "{{\"kind\":\"{kind}\",{key}\"mode\":{mode},\"screen\":[{screen_x},{screen_y}],\
         \"lat\":{lat},\"lon\":{lon},\"hover\":{hover},\"buttons\":{buttons},\
         \"modifiers\":{{\"shift\":{shift},\"ctrl\":{ctrl},\"alt\":{alt}}},\
         \"size\":[{size_w},{size_h}],\
         \"data\":{{\"nodes\":{nodes_count},\"ways\":{ways_count},\"relations\":{relations_count}}},\
         \"selection\":{{\"nodes\":[{nodes}],\"ways\":[{ways}],\"relations\":[{relations}]}},\
         {geometry},\
         {address_nodes}}}",
        kind = event.kind.as_str(),
        buttons = event.buttons,
        shift = event.modifiers.shift,
        ctrl = event.modifiers.ctrl,
        alt = event.modifiers.alt,
        nodes_count = context.data.nodes.len(),
        ways_count = context.data.ways.len(),
        relations_count = context.data.relations.len(),
        nodes = nodes.join(","),
        ways = ways.join(","),
        relations = relations.join(","),
    );
    (json.len() <= limit).then(|| json.into_bytes())
}

/// Parses the v2 `map_mode_event` answer.
///
/// Malformed JSON is fatal (the guest is garbage), while an op over a limit is
/// refused without disabling the guest: nothing is edited in either case.
fn parse_map_mode_result(bytes: &[u8]) -> Result<MapModeResult, WasmError> {
    if bytes.is_empty() {
        return Ok(MapModeResult::default());
    }
    let guest: GuestMapModeResult = serde_json::from_slice(bytes)
        .map_err(|error| WasmError::fatal(format!("map_mode_event returned bad JSON: {error}")))?;
    if guest.ops.len() > MAX_MAP_MODE_OPS {
        return Err(WasmError::new(format!(
            "map_mode_event returned {} ops, over the {MAX_MAP_MODE_OPS} limit",
            guest.ops.len()
        )));
    }
    let membership_ops = guest
        .ops
        .iter()
        .filter(|op| {
            matches!(
                op,
                GuestMapModeOp::AddMember { .. }
                    | GuestMapModeOp::RemoveMember { .. }
                    | GuestMapModeOp::Delete { .. }
            )
        })
        .count();
    if membership_ops > MAX_MAP_MODE_MEMBERSHIP_OPS {
        return Err(WasmError::new(format!(
            "map_mode_event returned {membership_ops} membership/delete ops, over the \
             {MAX_MAP_MODE_MEMBERSHIP_OPS} limit"
        )));
    }
    let mut ops = Vec::with_capacity(guest.ops.len());
    for op in guest.ops {
        ops.push(match op {
            GuestMapModeOp::AddNode {
                lat,
                lon,
                tags,
                as_ref,
            } => {
                if !valid_wgs84(lat, lon) {
                    return Err(WasmError::new(format!(
                        "add_node has an invalid coordinate {lat},{lon}"
                    )));
                }
                MapModeOp::AddNode {
                    lat,
                    lon,
                    tags: guest_tags(tags)?,
                    as_ref: guest_ref(as_ref, "add_node")?,
                }
            }
            GuestMapModeOp::AddWay {
                nodes,
                tags,
                select,
                as_ref,
            } => {
                if nodes.is_empty() || nodes.len() > MAX_MAP_MODE_WAY_NODES {
                    return Err(WasmError::new(format!(
                        "add_way needs 1 to {MAX_MAP_MODE_WAY_NODES} nodes, got {}",
                        nodes.len()
                    )));
                }
                let mut converted = Vec::with_capacity(nodes.len());
                for node in nodes {
                    converted.push(match node {
                        GuestWayNode::Id(id) => MapModeWayNode::Id(id),
                        GuestWayNode::New { lat, lon } => {
                            if !valid_wgs84(lat, lon) {
                                return Err(WasmError::new(format!(
                                    "add_way has an invalid node coordinate {lat},{lon}"
                                )));
                            }
                            MapModeWayNode::New { lat, lon }
                        }
                        GuestWayNode::Ref { reference } => {
                            if reference.is_empty()
                                || reference.len() > MAX_MAP_MODE_REF_BYTES
                                || reference.chars().any(char::is_control)
                            {
                                return Err(WasmError::new(
                                    "add_way has an invalid node ref".to_owned(),
                                ));
                            }
                            MapModeWayNode::Ref(reference)
                        }
                    });
                }
                MapModeOp::AddWay {
                    nodes: converted,
                    tags: guest_tags(tags)?,
                    select,
                    as_ref: guest_ref(as_ref, "add_way")?,
                }
            }
            GuestMapModeOp::InsertNode {
                way,
                lat,
                lon,
                as_ref,
            } => {
                if !valid_wgs84(lat, lon) {
                    return Err(WasmError::new(format!(
                        "insert_node has an invalid coordinate {lat},{lon}"
                    )));
                }
                let as_ref = guest_ref(as_ref, "insert_node")?;
                MapModeOp::InsertNode {
                    way,
                    lat,
                    lon,
                    as_ref,
                }
            }
            GuestMapModeOp::SetTags { kind, id, tags } => MapModeOp::SetTags {
                primitive: guest_primitive(&kind, id)?,
                tags: guest_tags(tags)?,
            },
            GuestMapModeOp::AddMember {
                relation,
                kind,
                id,
                role,
            } => {
                if role.len() > MAX_MAP_MODE_ROLE_BYTES {
                    return Err(WasmError::new(format!(
                        "add_member role is {} bytes, over the {MAX_MAP_MODE_ROLE_BYTES} limit",
                        role.len()
                    )));
                }
                MapModeOp::AddMember {
                    relation,
                    kind: guest_member_kind(&kind)?,
                    id: guest_id(id, "add_member")?,
                    role,
                }
            }
            GuestMapModeOp::RemoveMember {
                relation,
                kind,
                id,
                role,
            } => {
                if role.len() > MAX_MAP_MODE_ROLE_BYTES {
                    return Err(WasmError::new(format!(
                        "remove_member role is {} bytes, over the {MAX_MAP_MODE_ROLE_BYTES} limit",
                        role.len()
                    )));
                }
                MapModeOp::RemoveMember {
                    relation,
                    kind: guest_member_kind(&kind)?,
                    id: guest_id(id, "remove_member")?,
                    role,
                }
            }
            GuestMapModeOp::Delete { kind, id } => MapModeOp::Delete {
                kind: guest_member_kind(&kind)?,
                id: guest_id(id, "delete")?,
            },
            GuestMapModeOp::Select { kind, id } => MapModeOp::Select {
                primitive: guest_primitive(&kind, id)?,
            },
            GuestMapModeOp::ClearSelection => MapModeOp::ClearSelection,
            GuestMapModeOp::Message { text } => {
                let text = plugin_text(&text, MAX_MAP_MODE_MESSAGE_CHARS);
                if text.is_empty() {
                    continue;
                }
                MapModeOp::Message { text }
            }
        });
    }
    let status = guest
        .status
        .map(|text| plugin_text(&text, MAX_MAP_MODE_STATUS_CHARS))
        .filter(|text| !text.is_empty());
    let preview = parse_preview(guest.preview)?;
    let cursor_angle = match guest.cursor_angle {
        Some(angle) if angle.is_finite() => Some(angle.rem_euclid(360.0) as f32),
        Some(angle) => {
            return Err(WasmError::new(format!(
                "cursor_angle is not a finite number: {angle}"
            )));
        }
        None => None,
    };
    Ok(MapModeResult {
        ops,
        status,
        consumed: guest.consumed,
        preview,
        cursor_angle,
    })
}

/// One preview circle in the guest JSON.
#[derive(serde::Deserialize)]
struct GuestPreviewCircle {
    center: [f64; 2],
    radius_m: f64,
}

/// The v2.2 `preview` object.
#[derive(serde::Deserialize)]
struct GuestPreview {
    #[serde(default)]
    polylines: Vec<Vec<[f64; 2]>>,
    #[serde(default)]
    nodes: Vec<[f64; 2]>,
    #[serde(default)]
    circle: Option<GuestPreviewCircle>,
}

/// Parses the optional preview of a map-mode answer.
///
/// An over-limit or malformed preview is a semantic refusal of the event
/// (the caller turns the error into a status line and the guest stays alive),
/// never a fatal guest error. An empty preview normalises to `None`, which
/// clears whatever the previous event drew.
fn parse_preview(value: Option<serde_json::Value>) -> Result<Option<MapModePreview>, WasmError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let guest: GuestPreview = serde_json::from_value(value)
        .map_err(|error| WasmError::new(format!("preview is not valid: {error}")))?;
    if guest.polylines.len() > MAX_PREVIEW_POLYLINES {
        return Err(WasmError::new(format!(
            "preview has {} polylines, over the {MAX_PREVIEW_POLYLINES} limit",
            guest.polylines.len()
        )));
    }
    let coordinates: usize = guest.polylines.iter().map(Vec::len).sum();
    if coordinates > MAX_PREVIEW_COORDINATES {
        return Err(WasmError::new(format!(
            "preview has {coordinates} polyline coordinates, over the \
             {MAX_PREVIEW_COORDINATES} limit"
        )));
    }
    if guest.nodes.len() > MAX_PREVIEW_NODES {
        return Err(WasmError::new(format!(
            "preview has {} nodes, over the {MAX_PREVIEW_NODES} limit",
            guest.nodes.len()
        )));
    }
    let point = |coordinate: [f64; 2]| -> Result<(f64, f64), WasmError> {
        if !valid_wgs84(coordinate[0], coordinate[1]) {
            return Err(WasmError::new(format!(
                "preview has an invalid coordinate {},{}",
                coordinate[0], coordinate[1]
            )));
        }
        Ok((coordinate[0], coordinate[1]))
    };
    let mut polylines = Vec::with_capacity(guest.polylines.len());
    for line in guest.polylines {
        let mut converted = Vec::with_capacity(line.len());
        for coordinate in line {
            converted.push(point(coordinate)?);
        }
        polylines.push(converted);
    }
    let mut nodes = Vec::with_capacity(guest.nodes.len());
    for node in guest.nodes {
        nodes.push(point(node)?);
    }
    let circle = match guest.circle {
        Some(circle) => {
            let center = point(circle.center)?;
            if !circle.radius_m.is_finite() || circle.radius_m <= 0.0 {
                return Err(WasmError::new(format!(
                    "preview circle has an invalid radius {}",
                    circle.radius_m
                )));
            }
            Some(PreviewCircle {
                center,
                radius_m: circle.radius_m,
            })
        }
        None => None,
    };
    let preview = MapModePreview {
        polylines,
        nodes,
        circle,
    };
    Ok((!preview.is_empty()).then_some(preview))
}

/// Validates and converts a guest tag map.
fn guest_tags(tags: BTreeMap<String, String>) -> Result<Tags, WasmError> {
    if tags.len() > MAX_PLUGIN_TAGS {
        return Err(WasmError::new(format!(
            "{} tags, over the {MAX_PLUGIN_TAGS} tag limit",
            tags.len()
        )));
    }
    let mut out = Tags::new();
    for (key, value) in tags {
        if key.is_empty() {
            return Err(WasmError::new("a tag key must not be empty"));
        }
        for (what, text) in [("key", key.as_str()), ("value", value.as_str())] {
            if text.len() > MAX_PLUGIN_TAG_BYTES {
                return Err(WasmError::new(format!(
                    "a tag {what} is {} bytes, over the {MAX_PLUGIN_TAG_BYTES} byte limit",
                    text.len()
                )));
            }
            if text.chars().any(char::is_control) {
                return Err(WasmError::new(format!(
                    "a tag {what} contains a control character"
                )));
            }
        }
        out.put(key, value);
    }
    Ok(out)
}

/// Maps the guest's primitive type name onto the editor's type.
fn guest_primitive(kind: &str, id: i64) -> Result<EditorPrimitive, WasmError> {
    if id == 0 {
        return Err(WasmError::new("a primitive id must not be 0"));
    }
    match kind.to_ascii_lowercase().as_str() {
        "node" => Ok(EditorPrimitive::Node(id)),
        "way" => Ok(EditorPrimitive::Way(id)),
        "relation" => Ok(EditorPrimitive::Relation(id)),
        _ => Err(WasmError::new(format!("unknown primitive type `{kind}`"))),
    }
}

/// Validates an optional `as` ref name (ABI v2.2/v2.4).
fn guest_ref(name: Option<String>, op: &str) -> Result<Option<String>, WasmError> {
    if let Some(name) = &name
        && (name.is_empty()
            || name.len() > MAX_MAP_MODE_REF_BYTES
            || name.chars().any(char::is_control))
    {
        return Err(WasmError::new(format!("{op} has an invalid ref")));
    }
    Ok(name)
}

/// Validates the `type` of a membership or delete op (ABI v2.4).
fn guest_member_kind(kind: &str) -> Result<String, WasmError> {
    let kind = kind.to_ascii_lowercase();
    if matches!(kind.as_str(), "node" | "way" | "relation") {
        Ok(kind)
    } else {
        Err(WasmError::new(format!("unknown primitive type `{kind}`")))
    }
}

/// Parses a membership/delete op id: a number or a ref name (ABI v2.4).
fn guest_id(id: GuestMapId, op: &str) -> Result<MapModeId, WasmError> {
    match id {
        GuestMapId::Number(id) => {
            if id == 0 {
                return Err(WasmError::new("a primitive id must not be 0"));
            }
            Ok(MapModeId::Id(id))
        }
        GuestMapId::Ref { reference } => {
            guest_ref(Some(reference.clone()), op)?;
            Ok(MapModeId::Ref(reference))
        }
    }
}

/// One line of guest text with control characters dropped and a hard cap.
fn plugin_text(text: &str, maximum: usize) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(maximum)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase", tag = "kind")]
enum GuestOverlay {
    Marker {
        lat: f64,
        lon: f64,
        #[serde(default = "default_radius")]
        radius: f64,
        #[serde(default = "default_color")]
        color: [u8; 4],
    },
    Line {
        points: Vec<[f64; 2]>,
        #[serde(default = "default_width")]
        width: f64,
        #[serde(default = "default_color")]
        color: [u8; 4],
    },
    Arrow {
        from: [f64; 2],
        to: [f64; 2],
        #[serde(default = "default_width")]
        width: f64,
        #[serde(default = "default_color")]
        color: [u8; 4],
    },
    Text {
        lat: f64,
        lon: f64,
        #[serde(default)]
        text: String,
        #[serde(default = "default_text_size")]
        size: f64,
        #[serde(default = "default_color")]
        color: [u8; 4],
    },
}

impl GuestOverlay {
    fn into_overlay(self) -> Option<MapOverlay> {
        match self {
            Self::Marker {
                lat,
                lon,
                radius,
                color,
            } => valid_lat_lon(lat, lon).then(|| MapOverlay::Marker {
                lat,
                lon,
                radius: radius.clamp(0.5, 64.0) as f32,
                color,
            }),
            Self::Line {
                points,
                width,
                color,
            } => {
                let points: Vec<(f64, f64)> = points
                    .into_iter()
                    .filter(|[lat, lon]| valid_lat_lon(*lat, *lon))
                    .map(|[lat, lon]| (lat, lon))
                    .take(4096)
                    .collect();
                (points.len() >= 2).then(|| MapOverlay::Line {
                    points,
                    width: width.clamp(0.5, 32.0) as f32,
                    color,
                })
            }
            Self::Arrow {
                from,
                to,
                width,
                color,
            } => (valid_lat_lon(from[0], from[1]) && valid_lat_lon(to[0], to[1])).then(|| {
                MapOverlay::Arrow {
                    from: (from[0], from[1]),
                    to: (to[0], to[1]),
                    width: width.clamp(0.5, 32.0) as f32,
                    color,
                }
            }),
            Self::Text {
                lat,
                lon,
                text,
                size,
                color,
            } => {
                let text = label(text);
                (!text.is_empty() && valid_lat_lon(lat, lon)).then(|| MapOverlay::Text {
                    lat,
                    lon,
                    text,
                    size: size.clamp(6.0, 48.0) as f32,
                    color,
                })
            }
        }
    }
}

/// A guest label: one line, no control characters, capped at
/// [`TEXT_OVERLAY_MAX_CHARS`] characters and otherwise passed through.
fn label(text: String) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(TEXT_OVERLAY_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn default_radius() -> f64 {
    6.0
}

fn default_width() -> f64 {
    2.0
}

fn default_text_size() -> f64 {
    12.0
}

fn default_color() -> [u8; 4] {
    [232, 72, 64, 220]
}

fn finite(value: f64) -> bool {
    value.is_finite()
}

/// A guest coordinate must be finite and inside the WGS84 range.
///
/// The host drops an overlay with an impossible coordinate instead of handing
/// the painter a value that would project to infinity.
fn valid_lat_lon(lat: f64, lon: f64) -> bool {
    finite(lat) && finite(lon) && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)
}

fn severity(text: Option<&str>) -> Severity {
    match text.unwrap_or("warning").to_ascii_lowercase().as_str() {
        "error" => Severity::Error,
        "other" => Severity::Other,
        _ => Severity::Warning,
    }
}

fn truncate(text: String, maximum: usize) -> String {
    if text.chars().count() <= maximum {
        return text;
    }
    text.chars().take(maximum).collect()
}

/// True when the data set is small enough that serialising it cannot exceed
/// `limit`. This runs before building the JSON so a country-sized document is
/// skipped without a multi-megabyte temporary allocation.
fn input_fits(
    data: &DataSet,
    selection: &[crate::plugin::SelectedPrimitive],
    active_layer: Option<&ActiveLayer>,
    limit: usize,
) -> bool {
    let mut size = 160usize;
    for selected in selection {
        size = size.saturating_add(96 + tags_size(&selected.tags));
    }
    if let Some(layer) = active_layer {
        size = size.saturating_add(64 + layer.name.len().saturating_mul(2));
    }
    for node in data.nodes.values() {
        size = size.saturating_add(64 + tags_size(&node.tags));
        if size > limit {
            return false;
        }
    }
    for way in data.ways.values() {
        size = size.saturating_add(64 + way.nodes.len().saturating_mul(8) + tags_size(&way.tags));
        if size > limit {
            return false;
        }
    }
    for relation in data.relations.values() {
        size = size.saturating_add(
            64 + relation.members.len().saturating_mul(24) + tags_size(&relation.tags),
        );
        if size > limit {
            return false;
        }
    }
    size <= limit
}

fn tags_size(tags: &crate::model::Tags) -> usize {
    tags.iter()
        .map(|(key, value)| 8 + key.len().saturating_mul(2) + value.len().saturating_mul(2))
        .sum()
}

#[cfg(test)]
fn dataset_json(data: &DataSet, limit: usize) -> Option<Vec<u8>> {
    context_json(&PluginContext::new(data), limit)
}

/// The full hook input: data set, counts, selection with tags, and the
/// viewport box when the GUI has one.
fn context_json(context: &PluginContext<'_>, limit: usize) -> Option<Vec<u8>> {
    let data = context.data;
    if !input_fits(
        data,
        &context.selection,
        context.active_layer.as_ref(),
        limit,
    ) {
        return None;
    }
    let nodes: Vec<serde_json::Value> = data
        .nodes
        .values()
        .map(|node| {
            serde_json::json!({
                "id": node.id,
                "lat": node.lat,
                "lon": node.lon,
                "tags": tags_json(&node.tags),
                "deleted": node.deleted,
            })
        })
        .collect();
    let ways: Vec<serde_json::Value> = data
        .ways
        .values()
        .map(|way| {
            serde_json::json!({
                "id": way.id,
                "nodes": way.nodes,
                "tags": tags_json(&way.tags),
                "deleted": way.deleted,
            })
        })
        .collect();
    let relations: Vec<serde_json::Value> = data
        .relations
        .values()
        .map(|relation| {
            let members: Vec<serde_json::Value> = relation
                .members
                .iter()
                .map(|member| {
                    serde_json::json!({
                        "type": member.kind,
                        "ref": member.id,
                        "role": member.role,
                    })
                })
                .collect();
            serde_json::json!({
                "id": relation.id,
                "members": members,
                "tags": tags_json(&relation.tags),
                "deleted": relation.deleted,
            })
        })
        .collect();
    let selection: Vec<serde_json::Value> = context
        .selection
        .iter()
        .map(|selected| {
            let (kind, id) = match selected.primitive {
                crate::editor::Primitive::Node(id) => ("node", id),
                crate::editor::Primitive::Way(id) => ("way", id),
                crate::editor::Primitive::Relation(id) => ("relation", id),
            };
            let mut value = serde_json::json!({
                "type": kind,
                "id": id,
                "tags": tags_json(&selected.tags),
            });
            // A node's position is cheap to repeat and saves the guest a
            // lookup for the common "label the selected node" case.
            if let crate::editor::Primitive::Node(id) = selected.primitive
                && let Some(node) = data.nodes.get(&id)
            {
                value["lat"] = node.lat.into();
                value["lon"] = node.lon.into();
            }
            value
        })
        .collect();
    let bounds = data.bounds.map(|bounds| {
        serde_json::json!({
            "min_lat": bounds.min_lat,
            "min_lon": bounds.min_lon,
            "max_lat": bounds.max_lat,
            "max_lon": bounds.max_lon,
        })
    });
    let viewport = context.viewport.map(|bounds| {
        serde_json::json!({
            "min_lat": bounds.min_lat,
            "min_lon": bounds.min_lon,
            "max_lat": bounds.max_lat,
            "max_lon": bounds.max_lon,
        })
    });
    // A compact id-only view of the selection: a guest that only needs "which
    // objects" does not have to walk the tagged `selection` array.
    let mut selection_nodes = Vec::new();
    let mut selection_ways = Vec::new();
    let mut selection_relations = Vec::new();
    for selected in &context.selection {
        match selected.primitive {
            crate::editor::Primitive::Node(id) => selection_nodes.push(id),
            crate::editor::Primitive::Way(id) => selection_ways.push(id),
            crate::editor::Primitive::Relation(id) => selection_relations.push(id),
        }
    }
    let active_layer = context.active_layer.as_ref().map(|layer| {
        let extent = layer.extent.map(|bounds| {
            serde_json::json!({
                "min_lat": bounds.min_lat,
                "min_lon": bounds.min_lon,
                "max_lat": bounds.max_lat,
                "max_lon": bounds.max_lon,
            })
        });
        serde_json::json!({ "name": layer.name, "extent": extent })
    });
    let body = serde_json::to_vec(&serde_json::json!({
        "bounds": bounds,
        "viewport": viewport,
        "active_layer": active_layer,
        "summary": {
            "nodes": data.nodes.len(),
            "ways": data.ways.len(),
            "relations": data.relations.len(),
        },
        "selection_summary": {
            "nodes": selection_nodes,
            "ways": selection_ways,
            "relations": selection_relations,
        },
        "selection": selection,
        "nodes": nodes,
        "ways": ways,
        "relations": relations,
    }))
    .ok()?;
    // A tiny fixed-width prologue lets a small guest such as the WAT example
    // branch without a JSON parser: `selection_active` is byte 20 and
    // `viewport_active` is byte 40, both `0` or `1`. The values repeat the
    // real `selection`/`viewport` fields below, which remain authoritative.
    let prefix = format!(
        "{{\"selection_active\":{},\"viewport_active\":{},",
        u8::from(!context.selection.is_empty()),
        u8::from(context.viewport.is_some())
    );
    let mut bytes = Vec::with_capacity(prefix.len() + body.len());
    bytes.extend_from_slice(prefix.as_bytes());
    bytes.extend_from_slice(&body[1..]);
    (bytes.len() <= limit).then_some(bytes)
}

/// Adds `node` to `data` when it is missing and fits in the remaining budget.
fn add_node_to_subset(
    data: &mut DataSet,
    source: &DataSet,
    id: i64,
    size: &mut usize,
    limit: usize,
) -> bool {
    if data.nodes.contains_key(&id) {
        return true;
    }
    let Some(node) = source.nodes.get(&id) else {
        return false;
    };
    let cost = 64 + tags_size(&node.tags);
    if size.saturating_add(cost) > limit {
        return false;
    }
    *size += cost;
    data.nodes.insert(id, node.clone());
    true
}

/// Adds `way` and every node it uses when the whole geometry fits.
fn add_way_to_subset(
    data: &mut DataSet,
    source: &DataSet,
    way: &Way,
    size: &mut usize,
    limit: usize,
) -> bool {
    if data.ways.contains_key(&way.id) {
        return true;
    }
    let mut cost = 64 + way.nodes.len().saturating_mul(8) + tags_size(&way.tags);
    let mut missing = Vec::new();
    for id in &way.nodes {
        if data.nodes.contains_key(id) {
            continue;
        }
        let Some(node) = source.nodes.get(id) else {
            continue;
        };
        cost = cost.saturating_add(64 + tags_size(&node.tags));
        missing.push(*id);
    }
    if size.saturating_add(cost) > limit {
        return false;
    }
    *size += cost;
    for id in missing {
        data.nodes.insert(id, source.nodes[&id].clone());
    }
    data.ways.insert(way.id, way.clone());
    true
}

/// Adds `relation` when its entry fits in the remaining budget.
fn add_relation_to_subset(
    data: &mut DataSet,
    relation: &Relation,
    size: &mut usize,
    limit: usize,
) -> bool {
    if data.relations.contains_key(&relation.id) {
        return true;
    }
    let cost = 64 + relation.members.len().saturating_mul(24) + tags_size(&relation.tags);
    if size.saturating_add(cost) > limit {
        return false;
    }
    *size += cost;
    data.relations.insert(relation.id, relation.clone());
    true
}

/// Whether one relation member is already part of the subset.
fn member_in_subset(data: &DataSet, member: &crate::model::Member) -> bool {
    match member.kind.as_str() {
        "node" => data.nodes.contains_key(&member.id),
        "way" => data.ways.contains_key(&member.id),
        "relation" => data.relations.contains_key(&member.id),
        _ => false,
    }
}

/// The hook input for `map_overlays`: the full document when it fits the
/// limit, otherwise as much of the current view as fits, with the selection
/// kept first.
///
/// Overlays are painted over the map, so a country-sized document must not
/// make the hook fail as a whole. The guest sees the same JSON shape and the
/// same limits; only the data set is the visible subset. Without a viewport
/// there is nothing to trim to, and the hook keeps the old
/// all-or-nothing behaviour.
fn overlay_context_json(context: &PluginContext<'_>, limit: usize) -> Option<Vec<u8>> {
    if input_fits(
        context.data,
        &context.selection,
        context.active_layer.as_ref(),
        limit,
    ) {
        return context_json(context, limit);
    }
    let viewport = context.viewport?;
    // The size estimate above is conservative but does not model the JSON
    // prologue exactly, so keep a margin and shrink further if the real
    // serialisation still does not fit.
    let mut budget = limit.saturating_sub(1024);
    loop {
        let data = visible_subset(context, viewport, budget);
        let trimmed = PluginContext {
            data: &data,
            selection: context.selection.clone(),
            viewport: context.viewport,
            active_layer: context.active_layer.clone(),
        };
        if let Some(bytes) = context_json(&trimmed, limit) {
            return Some(bytes);
        }
        if budget < 4096 {
            return None;
        }
        budget /= 2;
    }
}

/// The selection plus as many primitives of `viewport` as fit in `limit`
/// bytes, estimated like [`input_fits`].
fn visible_subset(
    context: &PluginContext<'_>,
    viewport: crate::model::Bounds,
    limit: usize,
) -> DataSet {
    let mut data = DataSet::default();
    data.bounds = context.data.bounds;
    let mut size = 160usize;
    for selected in &context.selection {
        size = size.saturating_add(96 + tags_size(&selected.tags));
    }
    if let Some(layer) = &context.active_layer {
        size = size.saturating_add(64 + layer.name.len().saturating_mul(2));
    }
    // The selection is never dropped: a guest that only labels the selected
    // object keeps working in a huge document.
    for selected in &context.selection {
        match selected.primitive {
            EditorPrimitive::Node(id) => {
                add_node_to_subset(&mut data, context.data, id, &mut size, limit);
            }
            EditorPrimitive::Way(id) => {
                if let Some(way) = context.data.ways.get(&id) {
                    add_way_to_subset(&mut data, context.data, way, &mut size, limit);
                }
            }
            EditorPrimitive::Relation(id) => {
                if let Some(relation) = context.data.relations.get(&id) {
                    add_relation_to_subset(&mut data, relation, &mut size, limit);
                }
            }
        }
    }
    // Ways that cross the view keep all their nodes, then standalone nodes
    // in the view, then the relations whose members made it in.
    for way in context.data.ways.values() {
        let visible = way.nodes.iter().any(|id| {
            context
                .data
                .nodes
                .get(id)
                .is_some_and(|node| viewport.contains(node.lon, node.lat))
        });
        if visible {
            add_way_to_subset(&mut data, context.data, way, &mut size, limit);
        }
    }
    for node in context.data.nodes.values() {
        if viewport.contains(node.lon, node.lat) {
            add_node_to_subset(&mut data, context.data, node.id, &mut size, limit);
        }
    }
    for relation in context.data.relations.values() {
        if relation
            .members
            .iter()
            .any(|member| member_in_subset(&data, member))
        {
            add_relation_to_subset(&mut data, relation, &mut size, limit);
        }
    }
    data
}

fn tags_json(tags: &crate::model::Tags) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    for (key, value) in tags.iter() {
        object.insert(key.to_owned(), serde_json::Value::String(value.to_owned()));
    }
    serde_json::Value::Object(object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Node, Relation, Tags, Way};

    /// Minimal guest used by several tests.
    const BASIC: &str = r#"
(module
  (import "env" "log" (func $log (param i32 i32 i32)))
  (memory (export "memory") 1 16)
  (data (i32.const 2048) "[{\"message\":\"wasm says hello\",\"severity\":\"warning\",\"primitives\":[{\"type\":\"node\",\"id\":7}]}]")
  (data (i32.const 4096) "[{\"kind\":\"marker\",\"lat\":52.5,\"lon\":13.4,\"radius\":9,\"color\":[1,2,3,240]}]")
  (data (i32.const 8192) "example")
  (data (i32.const 8199) "Example plugin")
  (data (i32.const 8213) "A tiny WASM example")
  (func (export "alloc") (param $len i32) (result i32)
    (i32.const 1024))
  (func (export "plugin_id") (result i64) (i64.const 0x200000000007))
  (func (export "plugin_name") (result i64) (i64.const 0x20070000000E))
  (func (export "plugin_description") (result i64) (i64.const 0x201500000013))
  (func (export "validate") (param $ptr i32) (param $len i32) (result i64)
    (call $log (i32.const 1) (local.get $ptr) (local.get $len))
    (i64.const 0x08000000005A))
  (func (export "map_overlays") (param $ptr i32) (param $len i32) (result i64)
    (i64.const 0x100000000048))
)
"#;

    fn plugin(source: &str) -> WasmPlugin {
        WasmPlugin::from_bytes(source.as_bytes(), Limits::default()).expect("loads")
    }

    fn load_error(source: &str, limits: Limits) -> WasmError {
        match WasmPlugin::from_bytes(source.as_bytes(), limits) {
            Ok(_) => panic!("expected the module to be rejected"),
            Err(error) => error,
        }
    }

    #[test]
    fn metadata_and_both_hooks_come_through_the_trait() {
        let plugin = plugin(BASIC);
        assert_eq!(plugin.id(), "example");
        assert_eq!(plugin.name(), "Example plugin");
        assert_eq!(plugin.description(), "A tiny WASM example");

        let mut data = DataSet::default();
        data.insert_node(Node::new(7, 52.5, 13.4));
        let errors = plugin.validate(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].test, "WASM plugin: Example plugin");
        assert_eq!(errors[0].message, "wasm says hello");
        assert_eq!(errors[0].severity, Severity::Warning);
        assert_eq!(errors[0].primitives, vec![Primitive::Node(7)]);

        assert_eq!(
            plugin.map_overlays(&data),
            vec![MapOverlay::Marker {
                lat: 52.5,
                lon: 13.4,
                radius: 9.0,
                color: [1, 2, 3, 240],
            }]
        );
    }

    #[test]
    fn input_json_is_passed_to_the_guest() {
        // The guest logs the input, and the log copy is bounded. This test
        // mainly proves that serialisation and the alloc/write path work.
        let plugin = plugin(BASIC);
        let mut data = DataSet::default();
        let mut node = Node::new(1, 1.0, 2.0);
        node.tags.put("name", "x");
        data.insert_node(node);
        let json = dataset_json(&data, MAX_INPUT_BYTES).unwrap();
        let json = String::from_utf8(json).unwrap();
        assert!(json.contains("\"nodes\""));
        assert!(json.contains("\"name\":\"x\""));
        assert!(json.contains("\"lat\":1.0"));
        assert_eq!(plugin.validate(&data).len(), 1);
    }

    #[test]
    fn unsupported_imports_and_missing_exports_are_rejected() {
        let import = r#"
        (module
          (import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "plugin_id") (result i64) (i64.const 0))
          (func (export "plugin_name") (result i64) (i64.const 0))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        let error = load_error(import, Limits::default());
        assert!(error.message().contains("unsupported import"), "{error}");

        let missing = BASIC.replace("plugin_name", "other_name");
        let error = load_error(&missing, Limits::default());
        assert!(error.message().contains("plugin_name"), "{error}");
    }

    #[test]
    fn oversized_modules_and_memories_are_rejected() {
        let limits = Limits {
            max_module_bytes: 32,
            ..Limits::default()
        };
        let error = load_error(BASIC, limits);
        assert!(
            error.message().contains("over the 32 byte limit"),
            "{error}"
        );

        let big_memory = r#"
        (module
          (memory (export "memory") 128)
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "plugin_id") (result i64) (i64.const 0))
          (func (export "plugin_name") (result i64) (i64.const 0))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        let error = load_error(big_memory, Limits::default());
        assert!(error.message().contains("instantiate"), "{error}");
    }

    #[test]
    fn a_hanging_guest_runs_out_of_fuel_instead_of_hanging_the_host() {
        let hanging = BASIC.replace(
            "(i64.const 0x100000000048)",
            r#"(local $i i32)
              (block $done
                (loop $again
                  (br_if $done (i32.ge_u (local.get $i) (i32.const 1000)))
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br $again)))
              (i64.const 0)"#,
        );
        let plugin = WasmPlugin::from_bytes(
            hanging.as_bytes(),
            Limits {
                max_fuel: 10_000,
                ..Limits::default()
            },
        )
        .expect("loads");
        let data = DataSet::default();
        let error = plugin
            .run_hook("map_overlays", &PluginContext::new(&data))
            .unwrap_err();
        assert!(error.message().contains("fuel"), "{error}");
        // The public hook still returns an empty vector, never a panic.
        assert!(plugin.map_overlays(&data).is_empty());
    }

    #[test]
    fn malformed_and_out_of_bounds_outputs_yield_nothing() {
        let bad_json = BASIC.replace("\\\"message\\\":\\\"wasm says hello\\\"", "not json");
        let bad = plugin(&bad_json);
        assert!(bad.validate(&DataSet::default()).is_empty());

        let out_of_bounds = BASIC.replace("0x100000000048", "0x200000000010");
        let bad = plugin(&out_of_bounds);
        assert!(bad.map_overlays(&DataSet::default()).is_empty());
    }

    #[test]
    fn the_packed_buffer_abi_rejects_impossible_pointers_and_lengths() {
        let plugin = plugin(BASIC);
        let (store, instance) = plugin.instantiate().expect("instantiates");
        let pack = |pointer: u32, length: u32| ((u64::from(pointer) << 32) | u64::from(length)) as i64;
        // A negative packed value and a zero length mean "nothing".
        assert!(read_packed(&store, &instance, -1, 1024, "test", 1024).is_err());
        assert_eq!(
            read_packed(&store, &instance, 0, 1024, "test", 1024).unwrap(),
            Vec::<u8>::new()
        );
        // A length over the caller's limit is refused before touching memory.
        assert!(read_packed(&store, &instance, pack(0, 2048), 1024, "test", 1024).is_err());
        // The memory is one 64 KiB page: a pointer past the end, or a length
        // running past it, must be refused without an overflow.
        assert!(read_packed(&store, &instance, pack(0x2_0000, 1), 16, "test", 16).is_err());
        assert!(
            read_packed(&store, &instance, pack(0xFFFF, 0xFFFF), 0xFFFF, "test", 0xFFFF).is_err()
        );
        // A real in-bounds buffer still reads.
        assert_eq!(
            read_packed(&store, &instance, pack(0, 4), 4, "test", 4).unwrap(),
            vec![0, 0, 0, 0]
        );
    }

    #[test]
    fn malformed_guest_json_is_rejected_without_panicking() {
        let plugin = plugin(BASIC);
        for text in [
            "[",
            "]",
            "null",
            "{}",
            "[1]",
            "[null]",
            "[{\"message\":1}]",
            "[{\"message\":\"ok\",\"primitives\":\"nope\"}]",
            "[{\"message\":\"ok\",\"primitives\":[{\"type\":\"node\",\"id\":\"x\"}]}]",
            "[{\"message\":\"ok\"},]",
            "[] extra",
            "[{\"message\":\"first\",\"message\":\"second\"}]",
            "[{\"message\":\"a\u{0}b\"}]",
            "[{\"message\":\"\\ud800\"}]",
        ] {
            assert!(plugin.parse_findings(text.as_bytes()).is_err(), "{text:?}");
        }
        assert!(plugin.parse_findings(b"").is_ok());
        // Deep nesting hits the JSON recursion limit instead of the stack.
        let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(plugin.parse_findings(deep.as_bytes()).is_err());
        assert!(plugin.parse_overlays(deep.as_bytes()).is_err());
        assert!(parse_actions(deep.as_bytes()).is_err());

        // Huge numbers and wrong types in the overlay ABI never produce a
        // non-finite overlay.
        for text in [
            r#"[{"kind":"marker","lat":1e999,"lon":2}]"#,
            r#"[{"kind":"marker","lat":1,"lon":2,"radius":1e999}]"#,
            r#"[{"kind":"marker","lat":91,"lon":2}]"#,
            r#"[{"kind":"line","points":[[1,2]]}]"#,
            r#"[{"kind":"line","points":[[1,2],[3]]}]"#,
            r#"[{"kind":"arrow","from":[1,2],"to":[3,4],"width":-1}]"#,
            r#"[{"kind":"text","lat":1,"lon":2,"text":"a\u0000b","size":1e999}]"#,
            r#"[{"kind":"unknown"}]"#,
            r#"[{"kind":5}]"#,
        ] {
            let overlays = plugin.parse_overlays(text.as_bytes()).unwrap_or_default();
            for overlay in overlays {
                match overlay {
                    MapOverlay::Marker {
                        lat, lon, radius, ..
                    } => {
                        assert!(valid_lat_lon(lat, lon));
                        assert!(radius.is_finite());
                    }
                    MapOverlay::Line { width, .. } | MapOverlay::Arrow { width, .. } => {
                        assert!(width.is_finite());
                    }
                    MapOverlay::Text {
                        lat, lon, size, ..
                    } => {
                        assert!(valid_lat_lon(lat, lon));
                        assert!(size.is_finite());
                    }
                }
            }
        }

        // Commands and actions stay inside their caps for odd JSON too.
        for text in [
            "{}",
            "[{\"id\":\"\"}]",
            "[{\"id\":\"a b\"}]",
            "[{\"id\":\"ok\"}]",
            "[{\"id\":1}]",
            "[{\"id\":\"ok\",\"title\":\"x\",\"title\":\"y\"}]",
        ] {
            let _ = plugin.parse_commands(text.as_bytes());
        }
        for text in [
            "{}",
            "[]",
            r#"{"actions":[{"action":"zoom","bbox":{"min_lat":1,"min_lon":2,"max_lat":3,"max_lon":4}}]}"#,
            r#"{"actions":[{"action":"zoom","bbox":{"min_lat":1e999,"min_lon":2,"max_lat":3,"max_lon":4}}]}"#,
            r#"{"actions":[{"action":"select","ids":[{"type":"node","id":1},{"type":"bogus","id":2}]}]}"#,
            r#"{"actions":[{"action":"message","text":"hi"}]}"#,
            r#"{"actions":[{"action":"unknown"}]}"#,
            r#"{"actions":"nope"}"#,
        ] {
            let _ = parse_actions(text.as_bytes());
        }
        // Invalid UTF-8 is a JSON error, not a panic.
        assert!(plugin.parse_findings(&[0xff, 0xfe]).is_err());
        assert!(parse_actions(&[0x7b, 0xff]).is_err());
    }

    #[test]
    fn serialisation_covers_tags_ways_relations_and_bounds() {
        let mut data = DataSet {
            bounds: Some(crate::model::Bounds {
                min_lat: 1.0,
                min_lon: 2.0,
                max_lat: 3.0,
                max_lon: 4.0,
            }),
            ..DataSet::default()
        };
        let mut node = Node::new(1, 1.0, 2.0);
        node.tags.put("k", "v");
        data.insert_node(node);
        let mut way = Way::new(2);
        way.nodes = vec![1, 3];
        way.tags.put("highway", "residential");
        data.insert_way(way);
        let mut relation = Relation::new(4);
        relation.tags.put("type", "multipolygon");
        relation.members.push(crate::model::Member {
            kind: "way".to_owned(),
            id: 2,
            role: "outer".to_owned(),
        });
        data.insert_relation(relation);

        let json = dataset_json(&data, MAX_INPUT_BYTES).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["bounds"]["max_lat"], 3.0);
        assert_eq!(value["summary"]["nodes"], 1);
        assert_eq!(value["summary"]["ways"], 1);
        assert_eq!(value["summary"]["relations"], 1);
        assert_eq!(value["selection"], serde_json::json!([]));
        assert_eq!(value["viewport"], serde_json::Value::Null);
        assert_eq!(value["nodes"][0]["tags"]["k"], "v");
        assert_eq!(value["ways"][0]["nodes"][1], 3);
        assert_eq!(value["relations"][0]["members"][0]["type"], "way");
        assert_eq!(value["relations"][0]["members"][0]["role"], "outer");
    }

    #[test]
    fn context_json_carries_selection_tags_and_the_viewport() {
        let mut data = DataSet::default();
        let mut node = Node::new(7, 52.5, 13.4);
        node.tags.put("amenity", "bench");
        data.insert_node(node);
        let mut way = Way::new(8);
        way.tags.put("highway", "path");
        data.insert_way(way);

        let context = PluginContext {
            data: &data,
            selection: vec![
                crate::plugin::SelectedPrimitive {
                    primitive: crate::editor::Primitive::Node(7),
                    tags: data.nodes[&7].tags.clone(),
                },
                crate::plugin::SelectedPrimitive {
                    primitive: crate::editor::Primitive::Way(8),
                    tags: data.ways[&8].tags.clone(),
                },
            ],
            viewport: Some(crate::model::Bounds {
                min_lat: 52.0,
                min_lon: 13.0,
                max_lat: 53.0,
                max_lon: 14.0,
            }),
            active_layer: Some(ActiveLayer {
                name: "survey.osm".to_owned(),
                extent: Some(crate::model::Bounds {
                    min_lat: 51.0,
                    min_lon: 12.0,
                    max_lat: 54.0,
                    max_lon: 15.0,
                }),
            }),
        };
        let json = context_json(&context, MAX_INPUT_BYTES).unwrap();
        assert!(json.starts_with(b"{\"selection_active\":1,\"viewport_active\":1,"));
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["selection_active"], 1);
        assert_eq!(value["viewport_active"], 1);
        assert_eq!(value["active_layer"]["name"], "survey.osm");
        assert_eq!(value["active_layer"]["extent"]["max_lat"], 54.0);
        assert_eq!(value["selection_summary"]["nodes"], serde_json::json!([7]));
        assert_eq!(value["selection_summary"]["ways"], serde_json::json!([8]));
        assert_eq!(
            value["selection_summary"]["relations"],
            serde_json::json!([])
        );
        assert_eq!(value["selection"][0]["type"], "node");
        assert_eq!(value["selection"][0]["id"], 7);
        assert_eq!(value["selection"][0]["tags"]["amenity"], "bench");
        assert_eq!(value["selection"][0]["lat"], 52.5);
        assert_eq!(value["selection"][0]["lon"], 13.4);
        assert_eq!(value["selection"][1]["type"], "way");
        assert_eq!(value["selection"][1]["tags"]["highway"], "path");
        assert_eq!(value["viewport"]["max_lat"], 53.0);
        assert_eq!(value["viewport"]["min_lon"], 13.0);
    }

    #[test]
    fn guest_text_overlays_are_bounded_and_dropped_out_of_range() {
        let text = r#"
        (module
          (memory (export "memory") 1 2)
          (data (i32.const 1024) "example")
          (data (i32.const 1031) "Example plugin")
          (data (i32.const 4096) "TEXT_RESULT")
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "plugin_id") (result i64) (i64.const 0x040000000007))
          (func (export "plugin_name") (result i64) (i64.const 0x04070000000E))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        let payload = serde_json::json!([
            {"kind": "text", "lat": 52.5, "lon": 13.4, "text": "Selected node", "size": 14},
            {"kind": "text", "lat": 91.0, "lon": 13.4, "text": "off the globe"},
            {"kind": "text", "lat": 52.5, "lon": 13.4, "text": "  "},
            {"kind": "text", "lat": 52.5, "lon": 13.4, "text": "x".repeat(TEXT_OVERLAY_MAX_CHARS + 20)}
        ]);
        let json = serde_json::to_string(&payload).unwrap();
        let escaped = json.replace('\\', "\\\\").replace('"', "\\\"");
        let data_len = json.len();
        let source = text.replace("TEXT_RESULT", &escaped);
        let source = source.replace(
            "(func (export \"map_overlays\") (param i32 i32) (result i64) (i64.const 0))",
            &format!(
                "(func (export \"map_overlays\") (param i32 i32) (result i64) (i64.const 0x1000{:08X}))",
                data_len
            ),
        );
        let plugin = WasmPlugin::from_bytes(source.as_bytes(), Limits::default()).expect("loads");
        let overlays = plugin.map_overlays(&DataSet::default());
        assert_eq!(overlays.len(), 2);
        match &overlays[0] {
            MapOverlay::Text { text, size, .. } => {
                assert_eq!(text, "Selected node");
                assert_eq!(*size, 14.0);
            }
            other => panic!("unexpected overlay {other:?}"),
        }
        match &overlays[1] {
            MapOverlay::Text { text, .. } => {
                assert_eq!(text.chars().count(), TEXT_OVERLAY_MAX_CHARS);
            }
            other => panic!("unexpected overlay {other:?}"),
        }
    }

    #[test]
    fn a_large_document_is_skipped_before_it_is_built() {
        let mut data = DataSet::default();
        for id in 1..=100 {
            let mut node = Node::new(id, 1.0, 2.0);
            node.tags.put("description", "x".repeat(100));
            data.insert_node(node);
        }
        assert!(dataset_json(&data, 1024).is_none());
        assert!(dataset_json(&data, MAX_INPUT_BYTES).is_some());
    }

    /// A data set whose JSON is comfortably over `MAX_INPUT_BYTES`.
    fn oversized_nodes() -> DataSet {
        let mut data = DataSet::default();
        for id in 1..=4000 {
            let mut node = Node::new(id, 1.0, 2.0);
            node.tags.put("description", "x".repeat(300));
            data.insert_node(node);
        }
        data
    }

    /// A data set large enough that its visible subset fills the whole
    /// `MAX_INPUT_BYTES` budget. The long coordinate decimals are the point:
    /// the estimate allows 64 bytes per node, the real JSON needs more.
    fn country_sized_nodes() -> DataSet {
        let mut data = DataSet::default();
        for id in 1..=100_000 {
            data.insert_node(Node::new(id, 47.14123456789012, 9.523456789012345));
        }
        data
    }

    /// Data whose real JSON is larger than the size estimate: a relation
    /// member's `type`/`ref`/`role` object costs far more than the fixed 24
    /// bytes the estimate allows.
    fn relation_heavy_dataset() -> DataSet {
        let mut data = DataSet::default();
        for id in 1..=5000 {
            let mut node = Node::new(id, 1.0, 2.0);
            node.tags.put("name", "n");
            data.insert_node(node);
        }
        for id in 1..=5000 {
            let mut relation = Relation::new(id);
            for member in [1, 2] {
                relation.members.push(crate::model::Member {
                    kind: "node".to_owned(),
                    id: member,
                    role: "outer".to_owned(),
                });
            }
            data.insert_relation(relation);
        }
        data
    }

    #[test]
    fn a_small_document_is_passed_whole_to_overlays() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 1.0, 2.0));
        let context = PluginContext {
            data: &data,
            selection: Vec::new(),
            // The node is outside this view, but the whole document fits, so
            // nothing is trimmed.
            viewport: Some(crate::model::Bounds {
                min_lat: 50.0,
                min_lon: 10.0,
                max_lat: 51.0,
                max_lon: 11.0,
            }),
            active_layer: None,
        };
        let json = overlay_context_json(&context, MAX_INPUT_BYTES).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(parsed["nodes"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn overlays_see_the_visible_subset_of_a_large_document() {
        // The example guest has 1 MiB of memory; a smaller input budget keeps
        // the test fast while still forcing the trimming path.
        let limits = Limits {
            max_input_bytes: 16 * 1024,
            ..Limits::default()
        };
        // The example's scratch buffer sits above its static answers here, so
        // a 16 KiB input does not overwrite the overlay JSON.
        let source = BASIC.replace("(i32.const 1024)", "(i32.const 32768)");
        let plugin =
            WasmPlugin::from_bytes(source.as_bytes(), limits.clone()).expect("loads");
        let data = oversized_nodes();
        let context = PluginContext {
            data: &data,
            selection: Vec::new(),
            viewport: Some(crate::model::Bounds {
                min_lat: 0.5,
                min_lon: 1.5,
                max_lat: 1.5,
                max_lon: 2.5,
            }),
            active_layer: None,
        };
        let json = overlay_context_json(&context, limits.max_input_bytes)
            .expect("the visible subset fits the limit");
        assert!(json.len() <= limits.max_input_bytes, "{}", json.len());
        let parsed: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let nodes = parsed["nodes"].as_array().unwrap();
        assert!(!nodes.is_empty(), "the view still gets data");
        assert!(
            nodes.len() < data.nodes.len(),
            "the document was trimmed: {} of {}",
            nodes.len(),
            data.nodes.len()
        );
        // The guest runs and answers instead of being skipped with a warning.
        assert_eq!(plugin.map_overlays_with(&context).len(), 1);
    }

    #[test]
    fn a_budget_trimmed_document_stays_under_the_limit() {
        for data in [country_sized_nodes(), relation_heavy_dataset()] {
            let context = PluginContext {
                data: &data,
                selection: Vec::new(),
                viewport: Some(crate::model::Bounds {
                    min_lat: -90.0,
                    min_lon: -180.0,
                    max_lat: 90.0,
                    max_lon: 180.0,
                }),
                active_layer: None,
            };
            let json = overlay_context_json(&context, MAX_INPUT_BYTES)
                .expect("the trimmed document fits");
            assert!(json.len() <= MAX_INPUT_BYTES, "{}", json.len());
        }
    }

    #[test]
    fn overlays_keep_the_selection_and_need_a_viewport_to_trim() {
        use crate::plugin::SelectedPrimitive;
        let data = oversized_nodes();
        let selection = vec![SelectedPrimitive {
            primitive: crate::editor::Primitive::Node(4000),
            tags: data.nodes[&4000].tags.clone(),
        }];
        let context = PluginContext {
            data: &data,
            selection,
            // Nothing is in this view; the selected node must still arrive.
            viewport: Some(crate::model::Bounds {
                min_lat: 50.0,
                min_lon: 10.0,
                max_lat: 51.0,
                max_lon: 11.0,
            }),
            active_layer: None,
        };
        let json = overlay_context_json(&context, MAX_INPUT_BYTES).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let ids: Vec<i64> = parsed["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, vec![4000], "only the selection is in view");

        // Without a viewport there is nothing to trim to: the hook keeps its
        // documented all-or-nothing limit.
        let context = PluginContext {
            data: &data,
            selection: Vec::new(),
            viewport: None,
            active_layer: None,
        };
        assert!(overlay_context_json(&context, MAX_INPUT_BYTES).is_none());
    }

    #[test]
    fn loader_applies_the_trust_policy_and_revokes_a_changed_hash() {
        use crate::plugin::trust::TrustStore;

        let root = std::env::temp_dir().join(format!(
            "rosm-wasm-trust-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let plugins = root.join("plugins");
        let downloads = root.join("downloads");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let module = downloads.join("example.wat");
        std::fs::write(&module, BASIC).unwrap();

        let mut policy =
            TrustPolicy::sandboxed(Some(plugins.clone()), TrustStore::default());
        let report = load_dir_with_trust(&downloads, Limits::default(), &mut policy);
        assert_eq!(report.plugins.len(), 1);
        assert!(!report.plugins[0].is_trusted());
        let hash = report.plugins[0]
            .content_hash()
            .expect("a disk module has a hash")
            .to_owned();
        assert_eq!(hash, sha256_hex(BASIC.as_bytes()));
        assert!(report.plugins[0].trust_reason().unwrap().contains("allow-list"));

        // Trust the exact bytes and reload: the module may run now.
        let hash = report.plugins[0].content_hash().unwrap().to_owned();
        let mut store = TrustStore::default();
        assert!(store.trust(&module, &hash));
        let mut policy = TrustPolicy::sandboxed(Some(plugins.clone()), store);
        let report = load_dir_with_trust(&downloads, Limits::default(), &mut policy);
        assert!(report.plugins[0].is_trusted());
        assert!(report.plugins[0].trust_reason().is_none());

        // Change the bytes at the same path: the entry is dropped, not reused.
        std::fs::write(&module, BASIC.replace("Example plugin", "Changed plugin")).unwrap();
        let report = load_dir_with_trust(&downloads, Limits::default(), &mut policy);
        assert!(!report.plugins[0].is_trusted());
        assert!(report.plugins[0]
            .trust_reason()
            .unwrap()
            .contains("changed since it was trusted"));
        assert!(policy.store().trusted_hash(&module).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_dir_skips_bad_files_and_reports_why() {        let dir = std::env::temp_dir().join(format!(
            "rosm-wasm-plugins-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("good.wasm"), BASIC).unwrap();
        std::fs::write(dir.join("bad.wasm"), "this is not wasm").unwrap();
        std::fs::write(dir.join("ignored.txt"), "no").unwrap();
        let report = load_dir(&dir, Limits::default());
        assert_eq!(report.plugins.len(), 1);
        assert_eq!(report.plugins[0].id(), "example");
        assert_eq!(
            report.plugins[0].source_path(),
            Some(dir.join("good.wasm").as_path())
        );
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].path.ends_with("bad.wasm"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tags_and_severity_helpers_are_total() {
        assert_eq!(severity(Some("ERROR")), Severity::Error);
        assert_eq!(severity(Some("other")), Severity::Other);
        assert_eq!(severity(None), Severity::Warning);
        assert_eq!(truncate("abcdef".to_owned(), 3), "abc");
        let mut tags = Tags::new();
        tags.put("a", "b");
        assert_eq!(tags_json(&tags)["a"], "b");
    }

    /// Escapes text for a WAT data string.
    fn escaped(text: &str) -> String {
        text.replace('\\', "\\\\").replace('"', "\\\"")
    }

    /// A packed `i64` constant for `(pointer, length)`.
    fn packed(pointer: u32, length: usize) -> String {
        format!("(i64.const 0x{pointer:08X}{:08X})", length as u32)
    }

    /// A guest that exercises settings, commands and logging. Its validate
    /// stores a default greeting only when the key is missing, logs one line,
    /// and `run_command` stores `runs=1` and returns the given action JSON.
    fn settings_guest(commands: &str, actions: &str, log: &str) -> String {
        let (commands_len, actions_len, log_len) = (commands.len(), actions.len(), log.len());
        let commands = escaped(commands);
        let actions = escaped(actions);
        let log = escaped(log);
        format!(
            r#"
(module
  (import "env" "log" (func $log (param i32 i32 i32)))
  (import "env" "get_setting" (func $get (param i32 i32) (result i64)))
  (import "env" "set_setting" (func $set (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1 16)
  (global $next (mut i32) (i32.const 16384))
  (data (i32.const 1024) "settings-guest")
  (data (i32.const 1038) "Settings guest")
  (data (i32.const 2048) "{commands}")
  (data (i32.const 4096) "{actions}")
  (data (i32.const 8192) "{log}")
  (data (i32.const 9000) "greeting")
  (data (i32.const 9008) "default-greeting")
  (data (i32.const 9024) "runs")
  (data (i32.const 9028) "1")
  (func (export "alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $next))
    (global.set $next (i32.add (global.get $next) (i32.add (local.get $len) (i32.const 16))))
    (local.get $ptr))
  (func (export "plugin_id") (result i64) (i64.const 0x04000000000E))
  (func (export "plugin_name") (result i64) (i64.const 0x040E0000000E))
  (func (export "validate") (param i32 i32) (result i64)
    (local $value i64)
    (local.set $value (call $get (i32.const 9000) (i32.const 8)))
    (if (i64.eq (i64.and (local.get $value) (i64.const 0xFFFFFFFF)) (i64.const 0))
      (then (drop (call $set (i32.const 9000) (i32.const 8)
                              (i32.const 9008) (i32.const 16)))))
    (call $log (i32.const 1) (i32.const 8192) (i32.const {log_len}))
    (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "commands") (result i64) {commands_result})
  (func (export "run_command")
    (param $id i32) (param $len i32) (param $ctx i32) (param $ctx_len i32) (result i64)
    (drop (call $set (i32.const 9024) (i32.const 4) (i32.const 9028) (i32.const 1)))
    (call $log (i32.const 1) (i32.const 8192) (i32.const {log_len}))
    {actions_result})
)"#,
            commands_result = packed(2048, commands_len),
            actions_result = packed(4096, actions_len),
            log_len = log_len,
        )
    }

    fn settings_plugin(commands: &str, actions: &str, log: &str) -> WasmPlugin {
        WasmPlugin::from_bytes(
            settings_guest(commands, actions, log).as_bytes(),
            Limits::default(),
        )
        .expect("loads")
    }

    #[test]
    fn settings_round_trip_through_the_shared_store() {
        let plugin = settings_plugin("[]", r#"{"actions":[]}"#, "tick");
        let data = DataSet::default();
        plugin.validate(&data);
        assert_eq!(
            plugin.plugin_settings().get("greeting").map(String::as_str),
            Some("default-greeting")
        );
        // A second call reads the stored value and does not overwrite it.
        plugin.validate(&data);
        assert_eq!(
            plugin.plugin_settings().get("greeting").map(String::as_str),
            Some("default-greeting")
        );

        // Restored settings are visible to the next call ...
        plugin.restore_plugin_settings(&BTreeMap::from([(
            "greeting".to_owned(),
            "restored".to_owned(),
        )]));
        assert_eq!(
            plugin.plugin_settings().get("greeting").map(String::as_str),
            Some("restored")
        );
        plugin.validate(&data);
        assert_eq!(
            plugin.plugin_settings().get("greeting").map(String::as_str),
            Some("restored")
        );

        // ... and the store caps what a config file can inject.
        let many: BTreeMap<_, _> = (0..100)
            .map(|index| (format!("k{index}"), "v".to_owned()))
            .collect();
        plugin.restore_plugin_settings(&many);
        assert_eq!(plugin.plugin_settings().len(), MAX_SETTINGS);
        plugin.restore_plugin_settings(&BTreeMap::from([(
            "big".to_owned(),
            "x".repeat(MAX_SETTING_VALUE_BYTES + 1),
        )]));
        assert!(!plugin.plugin_settings().contains_key("big"));
    }

    #[test]
    fn the_settings_ui_writes_through_the_same_caps() {
        let plugin = settings_plugin("[]", r#"{"actions":[]}"#, "tick");
        assert!(plugin.set_plugin_setting("greeting", "hi"));
        assert_eq!(
            plugin.plugin_settings().get("greeting").map(String::as_str),
            Some("hi")
        );
        assert!(!plugin.set_plugin_setting("", "x"));
        assert!(!plugin.set_plugin_setting(&"k".repeat(MAX_SETTING_KEY_BYTES + 1), "x"));
        assert!(!plugin.set_plugin_setting("big", &"x".repeat(MAX_SETTING_VALUE_BYTES + 1)));

        // The registry routes a write by plugin id and refuses an unknown one.
        let registry = crate::plugin::Registry::new(vec![Box::new(settings_plugin(
            "[]",
            r#"{"actions":[]}"#,
            "tick",
        ))]);
        assert!(registry.set_plugin_setting("settings-guest", "greeting", "hello"));
        assert!(!registry.set_plugin_setting("missing", "greeting", "hello"));
    }

    #[test]
    fn commands_dispatch_and_host_actions() {
        let plugin = settings_plugin(
            r#"[{"id":"hello","title":"Say hello","shortcut":"Ctrl+Alt+H"}]"#,
            r#"{"actions":[{"action":"status","text":"Hello from settings"},{"action":"zoom","bbox":{"min_lat":1.0,"min_lon":2.0,"max_lat":3.0,"max_lon":4.0}}]}"#,
            "command ran",
        );
        assert_eq!(
            plugin.commands(),
            vec![PluginCommand {
                id: "hello".to_owned(),
                title: "Say hello".to_owned(),
                shortcut: Some("Ctrl+Alt+H".to_owned()),
            }]
        );
        let data = DataSet::default();
        let actions = plugin.run_command("hello", &PluginContext::new(&data));
        assert_eq!(
            actions,
            vec![
                PluginAction::Status("Hello from settings".to_owned()),
                PluginAction::ZoomToBounds(crate::model::Bounds {
                    min_lat: 1.0,
                    min_lon: 2.0,
                    max_lat: 3.0,
                    max_lon: 4.0,
                }),
            ]
        );
        assert_eq!(
            plugin.plugin_settings().get("runs").map(String::as_str),
            Some("1")
        );
        // The command log line reached the ring buffer.
        let log = plugin.take_log();
        assert!(
            log.iter().any(|line| line.message == "command ran"),
            "{log:?}"
        );
    }

    #[test]
    fn unknown_host_actions_are_rejected() {
        let plugin = settings_plugin(
            r#"[{"id":"hello","title":"Say hello"}]"#,
            r#"{"actions":[{"action":"delete","id":1}]}"#,
            "tick",
        );
        let data = DataSet::default();
        let error = plugin
            .run_command_actions("hello", &PluginContext::new(&data))
            .unwrap_err();
        assert!(error.message().contains("bad JSON"), "{error}");
        assert!(plugin
            .run_command("hello", &PluginContext::new(&data))
            .is_empty());
    }

    #[test]
    fn command_metadata_is_bounded() {
        let too_many = format!(
            "[{}]",
            (0..=MAX_COMMANDS)
                .map(|index| format!(r#"{{"id":"c{index}","title":"C"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        let plugin = settings_plugin(&too_many, r#"{"actions":[]}"#, "tick");
        assert!(plugin.guest_commands().is_err());
        assert!(plugin.commands().is_empty());

        let bad_id = settings_plugin(
            r#"[{"id":"bad id","title":"Bad"}]"#,
            r#"{"actions":[]}"#,
            "tick",
        );
        assert!(bad_id.guest_commands().is_err());
    }

    #[test]
    fn the_log_ring_keeps_the_newest_lines_and_is_capped() {
        let plugin = settings_plugin("[]", r#"{"actions":[]}"#, "tick");
        let data = DataSet::default();
        for _ in 0..(MAX_LOG_LINES_KEPT + 40) {
            plugin.validate(&data);
        }
        let lines = plugin.take_log();
        assert_eq!(lines.len(), MAX_LOG_LINES_KEPT);
        assert!(lines.iter().all(|line| {
            line.plugin_id == "settings-guest"
                && line.level == "info"
                && line.message == "tick"
                && line.timestamp_millis > 0
        }));
        assert!(plugin.take_log().is_empty());
    }

    #[test]
    fn the_new_imports_must_have_the_documented_signatures() {
        let wrong = r#"
        (module
          (import "env" "get_setting" (func (param i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "plugin_id") (result i64) (i64.const 0))
          (func (export "plugin_name") (result i64) (i64.const 0))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        let error = load_error(wrong, Limits::default());
        assert!(error.message().contains("unsupported import"), "{error}");
    }

    use crate::plugin::{MapModeEventKind, Modifiers};



    fn mode_event(kind: MapModeEventKind) -> MapModeEvent {
        MapModeEvent {
            mode: "buildings".to_owned(),
            kind,
            screen: (10.0, 20.0),
            position: Some((52.5, 13.4)),
            hover: None,
            buttons: 1,
            modifiers: Modifiers::new(true, false, true),
            size: (800.0, 600.0),
            key: None,
            repeat: false,
        }
    }

    /// A v2 guest whose `map_mode_event` answers the press with `press` and
    /// every other kind with an empty result. The kind byte is at offset 9 of
    /// the event JSON (`{"kind":"...`), so the WAT needs no JSON parser.
    fn v2_guest(modes: &str, press: &str) -> String {
        let empty = r#"{"ops":[],"consumed":true}"#;
        format!(
            r#"
(module
  (memory (export "memory") 4 64)
  (data (i32.const 1024) "example")
  (data (i32.const 1031) "Example plugin")
  (data (i32.const 2048) "{modes}")
  (data (i32.const 65536) "{press}")
  (data (i32.const 8192) "{empty}")
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000007))
  (func (export "plugin_name") (result i64) (i64.const 0x04070000000E))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) {modes_result})
  (func (export "map_mode_event") (param $ptr i32) (param $len i32) (result i64)
    (if (result i64)
      (i32.eq (i32.load8_u (i32.add (local.get $ptr) (i32.const 9))) (i32.const 112))
      (then {press_result})
      (else {empty_result})))
)"#,
            modes = escaped(modes),
            press = escaped(press),
            empty = escaped(empty),
            modes_result = packed(2048, modes.len()),
            press_result = packed(65536, press.len()),
            empty_result = packed(8192, empty.len()),
        )
    }

    const V2_MODES: &str = r#"[{"id":"buildings","name":"Buildings","icon":"buildings","shortcut":"B","cursor":"crosshair"}]"#;

    #[test]
    fn v2_map_modes_are_offered_and_bad_entries_become_problems() {
        let modes = r#"[{"id":"buildings","name":"Buildings","icon":"buildings","shortcut":"B","cursor":"crosshair"},{"id":"bad-icon","name":"Bad icon","icon":"no-such-icon"},{"id":"dup-shortcut","name":"Duplicate","icon":"buildings","shortcut":"b"},{"id":"bad-cursor","name":"Bad cursor","icon":"buildings","cursor":"laser"}]"#;
        let plugin = plugin(&v2_guest(modes, "{}"));
        let offered = plugin.map_modes();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].id, "buildings");
        assert_eq!(offered[0].name, "Buildings");
        assert_eq!(offered[0].shortcut.as_deref(), Some("B"));
        assert_eq!(offered[0].cursor, "crosshair");
        let problems = plugin.plugin_problems();
        assert!(
            problems.iter().any(|problem| problem.contains("unknown icon")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("reuses the shortcut")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("unknown cursor")),
            "{problems:?}"
        );
    }

    #[test]
    fn v2_map_mode_event_returns_ops_status_and_consumed() {
        let press = r#"{"ops":[{"op":"add_way","nodes":[{"lat":52.5,"lon":13.4},{"lat":52.51,"lon":13.41},{"lat":52.5,"lon":13.4}],"tags":{"building":"yes"},"select":true}],"status":"added a shed","consumed":true}"#;
        let plugin = plugin(&v2_guest(V2_MODES, press));
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        let result = plugin.map_mode_event(&mode_event(MapModeEventKind::Press), &context);
        assert!(result.consumed);
        assert_eq!(result.status.as_deref(), Some("added a shed"));
        assert_eq!(result.ops.len(), 1);
        match &result.ops[0] {
            MapModeOp::AddWay {
                nodes, tags, select, ..
            } => {
                assert_eq!(nodes.len(), 3);
                assert_eq!(tags.get("building"), Some("yes"));
                assert!(*select, "the v2.1 select flag is parsed");
            }
            other => panic!("unexpected op {other:?}"),
        }
        // A drag gets the empty answer and the guest is still healthy.
        let drag = plugin.map_mode_event(&mode_event(MapModeEventKind::Drag), &context);
        assert!(drag.ops.is_empty() && drag.consumed);
        assert!(plugin.disabled_reason().is_none());
    }

    #[test]
    fn a_key_event_reaches_a_v23_guest_and_a_v2_guest_ignores_it() {
        let modes = V2_MODES;
        let key_answer = r#"{"ops":[],"status":"key seen","consumed":true}"#;
        let empty = r#"{"ops":[],"consumed":true}"#;
        let source = format!(
            r#"
(module
  (memory (export "memory") 1)
  (data (i32.const 1024) "keys")
  (data (i32.const 1032) "Keys plugin")
  (data (i32.const 2048) "{modes}")
  (data (i32.const 4096) "{key_answer}")
  (data (i32.const 8192) "{empty}")
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000004))
  (func (export "plugin_name") (result i64) (i64.const 0x04080000000B))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) {modes_result})
  (func (export "map_mode_event") (param $ptr i32) (param $len i32) (result i64)
    (if (result i64)
      ;; 'k' at offset 9: the kind is always the first field.
      (i32.eq (i32.load8_u (i32.add (local.get $ptr) (i32.const 9))) (i32.const 107))
      (then {key_result})
      (else {empty_result}))))
"#,
            modes = escaped(modes),
            key_answer = escaped(key_answer),
            empty = escaped(empty),
            modes_result = packed(2048, modes.len()),
            key_result = packed(4096, key_answer.len()),
            empty_result = packed(8192, empty.len()),
        );
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        let key = MapModeEvent {
            kind: MapModeEventKind::Key,
            key: Some("z".to_owned()),
            modifiers: Modifiers::new(false, false, true),
            repeat: false,
            ..mode_event(MapModeEventKind::Key)
        };

        // The v2.3 guest reads the key fields and answers.
        let guest = plugin(&source);
        let result = guest.map_mode_event(&key, &context);
        assert_eq!(result.status.as_deref(), Some("key seen"));
        assert!(guest.disabled_reason().is_none());

        // A v2 guest that only knows the pointer kinds ignores the key event:
        // the unknown fields do not break it and it answers nothing.
        let old = plugin(&v2_guest(
            V2_MODES,
            r#"{"ops":[],"status":"press","consumed":true}"#,
        ));
        let ignored = old.map_mode_event(&key, &context);
        assert!(ignored.ops.is_empty());
        assert_eq!(ignored.status, None, "the key event did not look like a press");
        assert!(old.disabled_reason().is_none(), "the guest stays loaded");
    }

    fn geometry_context(
        data: &DataSet,
        selection: Vec<crate::editor::Primitive>,
    ) -> PluginContext<'_> {
        PluginContext {
            data,
            selection: selection
                .into_iter()
                .map(|primitive| crate::plugin::SelectedPrimitive {
                    primitive,
                    tags: Tags::new(),
                })
                .collect(),
            viewport: None,
            active_layer: None,
        }
    }

    #[test]
    fn map_mode_event_carries_the_selection_geometry() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.5, 13.4));
        data.insert_node(Node::new(3, 52.51, 13.41));
        let mut way = Way::new(2);
        way.nodes = vec![1, 3];
        data.insert_way(way);
        let context = geometry_context(
            &data,
            vec![
                crate::editor::Primitive::Node(1),
                crate::editor::Primitive::Way(2),
            ],
        );
        let json =
            map_mode_event_json(&mode_event(MapModeEventKind::Press), &context, MAX_INPUT_BYTES)
                .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let geometry = &value["selection_geometry"];
        assert_eq!(geometry["nodes"][0]["id"], 1);
        assert_eq!(geometry["nodes"][0]["lat"], 52.5);
        assert_eq!(geometry["nodes"][0]["lon"], 13.4);
        assert_eq!(geometry["ways"][0]["id"], 2);
        assert_eq!(geometry["ways"][0]["nodes"][0]["id"], 1);
        assert_eq!(geometry["ways"][0]["nodes"][1]["id"], 3);
        assert_eq!(geometry["ways"][0]["nodes"][1]["lat"], 52.51);
        assert!(geometry.get("truncated").is_none());
        // The id-only selection stays for guests that do not read geometry.
        assert_eq!(value["selection"]["ways"][0], 2);
    }

    #[test]
    fn selection_geometry_is_capped_at_5000_nodes_and_flags_truncation() {
        let mut data = DataSet::default();
        let mut way = Way::new(2);
        for id in 1..=MAX_MAP_MODE_SELECTION_NODES as i64 + 2 {
            data.insert_node(Node::new(id, 52.0 + id as f64 / 10_000.0, 13.0));
            way.nodes.push(id);
        }
        data.insert_way(way);
        let context = geometry_context(&data, vec![crate::editor::Primitive::Way(2)]);
        let json =
            map_mode_event_json(&mode_event(MapModeEventKind::Press), &context, MAX_INPUT_BYTES)
                .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let geometry = &value["selection_geometry"];
        assert_eq!(
            geometry["ways"][0]["nodes"].as_array().unwrap().len(),
            MAX_MAP_MODE_SELECTION_NODES
        );
        assert_eq!(geometry["truncated"], true);

        // An empty selection sends empty lists and no truncation flag.
        let small = DataSet::default();
        let context = geometry_context(&small, Vec::new());
        let json =
            map_mode_event_json(&mode_event(MapModeEventKind::Move), &context, MAX_INPUT_BYTES)
                .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["selection_geometry"]["nodes"], serde_json::json!([]));
        assert_eq!(value["selection_geometry"]["ways"], serde_json::json!([]));
        assert!(value["selection_geometry"].get("truncated").is_none());
    }



    #[test]
    fn an_active_map_mode_keeps_guest_state_between_events() {
        let modes = V2_MODES;
        let first = r#"{"ops":[],"status":"first","consumed":true}"#;
        let again = r#"{"ops":[],"status":"again","consumed":true}"#;
        let source = format!(
            r#"
(module
  (memory (export "memory") 1)
  (global $count (mut i32) (i32.const 0))
  (data (i32.const 1024) "counter")
  (data (i32.const 1032) "Counter plugin")
  (data (i32.const 2048) "{modes}")
  (data (i32.const 4096) "{first}")
  (data (i32.const 8192) "{again}")
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000007))
  (func (export "plugin_name") (result i64) (i64.const 0x04080000000C))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) {modes_packed})
  (func (export "map_mode_event") (param i32 i32) (result i64)
    (global.set $count (i32.add (global.get $count) (i32.const 1)))
    (if (result i64) (i32.eq (global.get $count) (i32.const 1))
      (then {first_packed})
      (else {again_packed}))))
"#,
            modes = escaped(modes),
            first = escaped(first),
            again = escaped(again),
            modes_packed = packed(2048, modes.len()),
            first_packed = packed(4096, first.len()),
            again_packed = packed(8192, again.len()),
        );
        let plugin = plugin(&source);
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        // The same instance answers both events, so the global survives ...
        assert_eq!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Press), &context)
                .status
                .as_deref(),
            Some("first")
        );
        assert_eq!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Drag), &context)
                .status
                .as_deref(),
            Some("again")
        );
        // ... and leaving the mode drops it, so the next gesture starts over.
        plugin.reset_map_mode();
        assert_eq!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Press), &context)
                .status
                .as_deref(),
            Some("first")
        );
    }

    #[test]
    fn a_v1_guest_still_loads_and_validates() {
        // No `abi_version` export at all: the module is a v1 guest.
        let v1 = plugin(BASIC);
        assert_eq!(v1.abi_version, 1);
        assert!(v1.map_modes().is_empty());
        assert!(v1.plugin_problems().is_empty());
        let mut data = DataSet::default();
        data.insert_node(Node::new(7, 52.5, 13.4));
        assert_eq!(v1.validate(&data).len(), 1);

        // An explicit `abi_version` of 1 is the same.
        let explicit = BASIC.replace(
            "(func (export \"plugin_id\")",
            "(func (export \"abi_version\") (result i32) (i32.const 1))\n  (func (export \"plugin_id\")",
        );
        let explicit_plugin = plugin(&explicit);
        assert_eq!(explicit_plugin.abi_version, 1);
        assert_eq!(explicit_plugin.validate(&data).len(), 1);
    }

    #[test]
    fn an_unsupported_abi_version_is_rejected() {
        let source = BASIC.replace(
            "(func (export \"plugin_id\")",
            "(func (export \"abi_version\") (result i32) (i32.const 3))\n  (func (export \"plugin_id\")",
        );
        let error = load_error(&source, Limits::default());
        assert!(error.message().contains("unsupported ABI version 3"), "{error}");
    }

    #[test]
    fn map_mode_limits_refuse_the_whole_answer() {
        let too_many = format!(
            r#"{{"ops":[{}]}}"#,
            (0..=MAX_MAP_MODE_OPS)
                .map(|_| r#"{"op":"clear_selection"}"#)
                .collect::<Vec<_>>()
                .join(",")
        );
        let error = parse_map_mode_result(too_many.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("over the 4096"), "{error}");

        let bad_coordinate = r#"{"ops":[{"op":"add_node","lat":91,"lon":0}]}"#;
        let error = parse_map_mode_result(bad_coordinate.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("invalid coordinate"), "{error}");

        let long_tag = format!(
            r#"{{"ops":[{{"op":"add_node","lat":1,"lon":2,"tags":{{"k":"{}"}}}}]}}"#,
            "x".repeat(MAX_PLUGIN_TAG_BYTES + 1)
        );
        let error = parse_map_mode_result(long_tag.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("over the"), "{error}");

        let unknown_type =
            r#"{"ops":[{"op":"set_tags","type":"bogus","id":1,"tags":{}}]}"#;
        let error = parse_map_mode_result(unknown_type.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("unknown primitive type"), "{error}");

        // The good shape still parses after all those refusals.
        let ok = parse_map_mode_result(
            br#"{"ops":[{"op":"clear_selection"}],"status":"ok","consumed":true}"#,
        )
        .unwrap();
        assert_eq!(ok.ops, vec![MapModeOp::ClearSelection]);
        assert_eq!(ok.status.as_deref(), Some("ok"));
        assert!(ok.consumed);
    }

    #[test]
    fn insert_node_and_ref_reuse_parse_into_the_abi_types() {
        let result = parse_map_mode_result(
            br#"{"ops":[
                {"op":"insert_node","way":9,"lat":52.5,"lon":13.4,"as":"p1"},
                {"op":"add_way","nodes":[{"ref":"p1"},{"lat":52.5001,"lon":13.4001},{"ref":"p1"}],
                 "tags":{"building":"yes"}}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            result.ops[0],
            MapModeOp::InsertNode {
                way: 9,
                lat: 52.5,
                lon: 13.4,
                as_ref: Some("p1".to_owned()),
            }
        );
        let MapModeOp::AddWay { nodes, .. } = &result.ops[1] else {
            panic!("an add_way op");
        };
        assert_eq!(nodes[0], MapModeWayNode::Ref("p1".to_owned()));
        assert_eq!(nodes[2], MapModeWayNode::Ref("p1".to_owned()));

        // A ref name that could never be a valid key is refused, not applied.
        let bad_ref = br#"{"ops":[{"op":"add_way","nodes":[{"ref":"\u0000"}]}]}"#;
        let error = parse_map_mode_result(bad_ref).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("invalid node ref"), "{error}");

        let bad_insert = br#"{"ops":[{"op":"insert_node","way":9,"lat":91,"lon":0}]}"#;
        let error = parse_map_mode_result(bad_insert).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("invalid coordinate"), "{error}");
    }

    #[test]
    fn v24_refs_and_membership_ops_parse_into_the_abi_types() {
        let result = parse_map_mode_result(
            br#"{"ops":[
                {"op":"add_node","lat":52.5,"lon":13.4,"as":"n1",
                 "tags":{"addr:housenumber":"12"}},
                {"op":"add_way","nodes":[{"ref":"n1"},{"lat":52.5001,"lon":13.4001}],
                 "tags":{"building":"yes"},"as":"b1","select":true},
                {"op":"add_member","relation":20,"type":"way","id":{"ref":"b1"},
                 "role":"outer"},
                {"op":"remove_member","relation":20,"type":"node","id":7,
                 "role":"label"},
                {"op":"delete","type":"node","id":7}
            ]}"#,
        )
        .unwrap();
        assert_eq!(result.ops.len(), 5);
        assert!(matches!(
            &result.ops[0],
            MapModeOp::AddNode { as_ref: Some(name), tags, .. }
                if name == "n1" && tags.get("addr:housenumber") == Some("12")
        ));
        assert!(matches!(
            &result.ops[1],
            MapModeOp::AddWay { as_ref: Some(name), select: true, .. } if name == "b1"
        ));
        assert_eq!(
            result.ops[2],
            MapModeOp::AddMember {
                relation: 20,
                kind: "way".to_owned(),
                id: MapModeId::Ref("b1".to_owned()),
                role: "outer".to_owned(),
            }
        );
        assert_eq!(
            result.ops[3],
            MapModeOp::RemoveMember {
                relation: 20,
                kind: "node".to_owned(),
                id: MapModeId::Id(7),
                role: "label".to_owned(),
            }
        );
        assert_eq!(
            result.ops[4],
            MapModeOp::Delete {
                kind: "node".to_owned(),
                id: MapModeId::Id(7),
            }
        );

        // A bad ref name, an unknown member type and a long role are refused.
        for bad in [
            br#"{"ops":[{"op":"add_node","lat":1,"lon":2,"as":""}]}"#.as_slice(),
            br#"{"ops":[{"op":"add_member","relation":1,"type":"bogus","id":1}]}"#.as_slice(),
            br#"{"ops":[{"op":"delete","type":"way","id":{"ref":"\u0000"}}]}"#.as_slice(),
        ] {
            let error = parse_map_mode_result(bad).unwrap_err();
            assert!(!error.is_fatal(), "a semantic refusal keeps the guest alive");
        }
        let long_role = format!(
            r#"{{"ops":[{{"op":"add_member","relation":1,"type":"node","id":1,"role":"{}"}}]}}"#,
            "x".repeat(MAX_MAP_MODE_ROLE_BYTES + 1)
        );
        let error = parse_map_mode_result(long_role.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("role"), "{error}");
    }

    #[test]
    fn a_v24_event_refuses_more_than_64_membership_ops() {
        let ops: Vec<String> = (0..=MAX_MAP_MODE_MEMBERSHIP_OPS)
            .map(|_| r#"{"op":"delete","type":"node","id":1}"#.to_owned())
            .collect();
        let answer = format!(r#"{{"ops":[{}]}}"#, ops.join(","));
        let error = parse_map_mode_result(answer.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("membership/delete"), "{error}");
    }

    #[test]
    fn map_mode_event_carries_capped_address_nodes_and_parents() {
        let mut data = DataSet::default();
        for id in 1..=MAX_ADDRESS_NODES as i64 + 1 {
            let mut node = Node::new(id, 52.0 + id as f64 / 100_000.0, 13.0);
            node.tags.put("addr:housenumber", id.to_string());
            node.tags.put("addr:street", "Main Street");
            data.insert_node(node);
        }
        // Not an address node, and a deleted one: both are skipped.
        let mut plain = Node::new(1000, 52.0, 13.0);
        plain.tags.put("name", "no address");
        data.insert_node(plain);
        let mut deleted = Node::new(1001, 52.0, 13.0);
        deleted.tags.put("addr:housenumber", "1");
        deleted.deleted = true;
        data.insert_node(deleted);
        // One relation with more memberships of node 1 than the parent cap.
        let mut relation = Relation::new(20);
        for index in 0..MAX_ADDRESS_NODE_PARENTS + 1 {
            relation.members.push(crate::model::Member {
                kind: "node".to_owned(),
                id: 1,
                role: format!("r{index}"),
            });
        }
        relation.members.push(crate::model::Member {
            kind: "way".to_owned(),
            id: 2,
            role: "ignored".to_owned(),
        });
        data.insert_relation(relation);

        let context = PluginContext::new(&data);
        let json =
            map_mode_event_json(&mode_event(MapModeEventKind::Press), &context, MAX_INPUT_BYTES)
                .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let nodes = value["address_nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), MAX_ADDRESS_NODES, "capped at 500");
        assert_eq!(nodes[0]["id"], 1);
        assert_eq!(nodes[0]["tags"]["addr:housenumber"], "1");
        assert_eq!(nodes[0]["tags"]["addr:street"], "Main Street");
        assert_eq!(
            nodes[0]["parents"].as_array().unwrap().len(),
            MAX_ADDRESS_NODE_PARENTS,
            "parents are capped at 16"
        );
        assert_eq!(nodes[0]["parents"][0]["relation"], 20);
        assert_eq!(nodes[0]["parents"][0]["role"], "r0");
        assert_eq!(nodes[MAX_ADDRESS_NODES - 1]["id"], MAX_ADDRESS_NODES);
        assert!(
            nodes.iter().all(|node| node["id"] != 1000 && node["id"] != 1001),
            "a non-address and a deleted node are not sent"
        );

        // The viewport filters the list to the visible nodes.
        let context = PluginContext {
            data: &data,
            selection: Vec::new(),
            viewport: Some(crate::model::Bounds {
                min_lat: 52.0 + 9.5 / 100_000.0,
                min_lon: 12.999,
                max_lat: 52.0 + 10.5 / 100_000.0,
                max_lon: 13.001,
            }),
            active_layer: None,
        };
        let json =
            map_mode_event_json(&mode_event(MapModeEventKind::Move), &context, MAX_INPUT_BYTES)
                .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let nodes = value["address_nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 1, "only node 10 is in the viewport");
        assert_eq!(nodes[0]["id"], 10);
    }

    #[test]
    fn map_mode_cursor_angle_is_optional_and_normalised() {
        let result =
            parse_map_mode_result(br#"{"ops":[],"cursor_angle":372.5}"#).unwrap();
        assert_eq!(result.cursor_angle, Some(12.5));
        let negative =
            parse_map_mode_result(br#"{"ops":[],"cursor_angle":-15}"#).unwrap();
        assert_eq!(negative.cursor_angle, Some(345.0));
        let absent = parse_map_mode_result(br#"{"ops":[]}"#).unwrap();
        assert_eq!(absent.cursor_angle, None);
        let zero = parse_map_mode_result(br#"{"ops":[],"cursor_angle":0}"#).unwrap();
        assert_eq!(zero.cursor_angle, Some(0.0));
    }

    #[test]
    fn map_mode_preview_is_parsed_with_its_limits() {
        let result = parse_map_mode_result(
            br#"{"ops":[],"preview":{
                "polylines":[[[52.5,13.4],[52.51,13.41]]],
                "nodes":[[52.5,13.4]],
                "circle":{"center":[52.5,13.4],"radius_m":12.5}}}"#,
        )
        .unwrap();
        let preview = result.preview.expect("a preview");
        assert_eq!(
            preview.polylines,
            vec![vec![(52.5, 13.4), (52.51, 13.41)]]
        );
        assert_eq!(preview.nodes, vec![(52.5, 13.4)]);
        assert_eq!(
            preview.circle,
            Some(PreviewCircle {
                center: (52.5, 13.4),
                radius_m: 12.5
            })
        );

        // Absent and empty both clear the previous overlay.
        assert!(
            parse_map_mode_result(br#"{"ops":[]}"#)
                .unwrap()
                .preview
                .is_none()
        );
        assert!(
            parse_map_mode_result(br#"{"ops":[],"preview":{"polylines":[],"nodes":[]}}"#)
                .unwrap()
                .preview
                .is_none()
        );

        // A malformed preview is a semantic refusal: the guest stays alive.
        let too_many = format!(
            r#"{{"ops":[],"preview":{{"polylines":[{}]}}}}"#,
            (0..=MAX_PREVIEW_POLYLINES)
                .map(|_| "[[0,0]]")
                .collect::<Vec<_>>()
                .join(",")
        );
        let error = parse_map_mode_result(too_many.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("polylines"), "{error}");

        let bad_coordinate =
            br#"{"ops":[],"preview":{"nodes":[[91,0]]}}"#;
        let error = parse_map_mode_result(bad_coordinate).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("invalid coordinate"), "{error}");

        let bad_shape = br#"{"ops":[],"preview":"nope"}"#;
        let error = parse_map_mode_result(bad_shape).unwrap_err();
        assert!(!error.is_fatal(), "never disables the guest");
        assert!(error.message().contains("preview"), "{error}");

        let bad_radius =
            br#"{"ops":[],"preview":{"circle":{"center":[1,2],"radius_m":0}}}"#;
        let error = parse_map_mode_result(bad_radius).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("radius"), "{error}");
    }

    #[test]
    fn invalid_map_mode_json_disables_the_guest_for_the_session() {
        let plugin = plugin(&v2_guest(V2_MODES, "not json"));
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        assert!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Press), &context)
                .ops
                .is_empty()
        );
        let reason = plugin.disabled_reason().expect("disabled");
        assert!(reason.contains("bad JSON"), "{reason}");
        assert!(plugin.map_modes().is_empty(), "a disabled guest offers nothing");
        let log = plugin.take_log();
        assert!(
            log.iter()
                .any(|line| line.level == "error" && line.message.contains("disabled")),
            "{log:?}"
        );
        // Later calls are no-ops, never another instantiation or panic.
        assert!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Press), &context)
                .ops
                .is_empty()
        );
        assert!(plugin.validate(&data).is_empty());
    }

    #[test]
    fn an_invalid_preview_is_refused_without_disabling_the_guest() {
        let data = DataSet::default();
        let context = PluginContext::new(&data);

        // A good preview reaches the host.
        let good = plugin(&v2_guest(
            V2_MODES,
            r#"{"ops":[],"preview":{"nodes":[[52.5,13.4]]}}"#,
        ));
        let result = good.map_mode_event(&mode_event(MapModeEventKind::Press), &context);
        assert_eq!(result.preview.unwrap().nodes, vec![(52.5, 13.4)]);
        assert!(good.disabled_reason().is_none());

        // A malformed one is a semantic refusal: status, no preview, no kill.
        let bad = plugin(&v2_guest(
            V2_MODES,
            r#"{"ops":[],"preview":{"circle":{"center":[1,2],"radius_m":-1}}}"#,
        ));
        let result = bad.map_mode_event(&mode_event(MapModeEventKind::Press), &context);
        assert!(result.preview.is_none());
        assert!(
            result
                .status
                .as_deref()
                .is_some_and(|status| status.contains("preview")),
            "{:?}",
            result.status
        );
        assert!(bad.disabled_reason().is_none(), "the guest stays loaded");
    }

    #[test]
    fn a_looping_map_mode_guest_is_disabled_and_the_host_keeps_running() {
        let source = format!(
            r#"
(module
  (memory (export "memory") 1 2)
  (data (i32.const 1024) "loop")
  (data (i32.const 1032) "Loop plugin")
  (data (i32.const 2048) "{modes}")
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000004))
  (func (export "plugin_name") (result i64) (i64.const 0x04080000000B))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) {modes_result})
  (func (export "map_mode_event") (param i32 i32) (result i64)
    (local $i i32)
    (block $done
      (loop $again
        (br_if $done (i32.ge_u (local.get $i) (i32.const 1000000000)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $again)))
    (i64.const 0))
)"#,
            modes = escaped(V2_MODES),
            modes_result = packed(2048, V2_MODES.len()),
        );
        let plugin = WasmPlugin::from_bytes(
            source.as_bytes(),
            Limits {
                max_fuel: 10_000,
                ..Limits::default()
            },
        )
        .expect("loads");
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        assert!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Press), &context)
                .ops
                .is_empty()
        );
        let reason = plugin.disabled_reason().expect("disabled");
        assert!(reason.contains("fuel"), "{reason}");
        // The app keeps running: other hooks return empty answers, no panic.
        assert!(plugin.validate(&data).is_empty());
        assert!(plugin.map_overlays(&data).is_empty());
    }

    #[test]
    fn a_trapping_map_mode_guest_is_disabled() {
        let source = format!(
            r#"
(module
  (memory (export "memory") 1 2)
  (data (i32.const 1024) "trap")
  (data (i32.const 1032) "Trap plugin")
  (data (i32.const 2048) "{modes}")
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000004))
  (func (export "plugin_name") (result i64) (i64.const 0x04080000000B))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) {modes_result})
  (func (export "map_mode_event") (param i32 i32) (result i64)
    (unreachable))
)"#,
            modes = escaped(V2_MODES),
            modes_result = packed(2048, V2_MODES.len()),
        );
        let plugin =
            WasmPlugin::from_bytes(source.as_bytes(), Limits::default()).expect("loads");
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        assert!(
            plugin
                .map_mode_event(&mode_event(MapModeEventKind::Press), &context)
                .ops
                .is_empty()
        );
        let reason = plugin.disabled_reason().expect("disabled");
        assert!(reason.contains("trapped") || reason.contains("unreachable"), "{reason}");
        assert!(plugin.validate(&data).is_empty());
    }

    #[test]
    fn a_too_many_ops_event_is_refused_with_a_status() {
        let answer = format!(
            r#"{{"ops":[{}],"consumed":true}}"#,
            (0..=MAX_MAP_MODE_OPS)
                .map(|_| r#"{"op":"clear_selection"}"#)
                .collect::<Vec<_>>()
                .join(",")
        );
        let plugin = plugin(&v2_guest(V2_MODES, &answer));
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        let result = plugin.map_mode_event(&mode_event(MapModeEventKind::Press), &context);
        assert!(result.ops.is_empty(), "no op is applied");
        let status = result.status.expect("a status explains the refusal");
        assert!(status.contains("over the 4096"), "{status}");
        assert!(
            plugin.disabled_reason().is_none(),
            "a limit refusal leaves the guest running"
        );
    }

    #[test]
    fn a_v2_guest_without_the_event_export_reports_a_problem() {
        let modes = r#"[{"id":"m","name":"M","icon":"buildings"}]"#;
        let source = format!(
            r#"
        (module
          (memory (export "memory") 1)
          (data (i32.const 1024) "example")
          (data (i32.const 1031) "Example plugin")
          (data (i32.const 2048) "{modes}")
          (func (export "alloc") (param i32) (result i32) (i32.const 512))
          (func (export "plugin_id") (result i64) (i64.const 0x040000000007))
          (func (export "plugin_name") (result i64) (i64.const 0x04070000000E))
          (func (export "abi_version") (result i32) (i32.const 2))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_modes") (result i64) {modes_result})
        )"#,
            modes = escaped(modes),
            modes_result = packed(2048, modes.len()),
        );
        let plugin = plugin(&source);
        assert!(plugin.map_modes().is_empty());
        assert!(
            plugin
                .plugin_problems()
                .iter()
                .any(|problem| problem.contains("map_mode_event")),
            "{:?}",
            plugin.plugin_problems()
        );
    }

    #[test]
    fn map_mode_event_json_has_the_documented_fields() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(7, 52.5, 13.4));
        let context = PluginContext {
            data: &data,
            selection: vec![crate::plugin::SelectedPrimitive {
                primitive: crate::editor::Primitive::Node(7),
                tags: Tags::new(),
            }],
            viewport: None,
            active_layer: None,
        };
        let event = mode_event(MapModeEventKind::Press);
        let json = map_mode_event_json(&event, &context, MAX_INPUT_BYTES).unwrap();
        assert_eq!(&json[..9], b"{\"kind\":\"", "kind is first for small guests");
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["kind"], "press");
        assert_eq!(value["mode"], "buildings");
        assert_eq!(value["screen"], serde_json::json!([10.0, 20.0]));
        assert_eq!(value["lat"], 52.5);
        assert_eq!(value["lon"], 13.4);
        assert_eq!(value["buttons"], 1);
        assert_eq!(value["modifiers"]["shift"], true);
        assert_eq!(value["modifiers"]["ctrl"], false);
        assert_eq!(value["modifiers"]["alt"], true);
        assert_eq!(value["size"], serde_json::json!([800.0, 600.0]));
        assert_eq!(value["data"]["nodes"], 1);
        assert_eq!(value["selection"]["nodes"], serde_json::json!([7]));

        let escape = MapModeEvent {
            kind: MapModeEventKind::Escape,
            position: None,
            ..event.clone()
        };
        let json = map_mode_event_json(&escape, &context, MAX_INPUT_BYTES).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["kind"], "escape");
        assert_eq!(value["lat"], serde_json::Value::Null);
        assert_eq!(value["lon"], serde_json::Value::Null);

        // ABI v2.3: a key event puts the key fields right after `kind`.
        let key = MapModeEvent {
            kind: MapModeEventKind::Key,
            key: Some("z".to_owned()),
            repeat: true,
            ..event
        };
        let json = map_mode_event_json(&key, &context, MAX_INPUT_BYTES).unwrap();
        assert!(
            json.starts_with(
                b"{\"kind\":\"key\",\"key\":\"z\",\"alt\":true,\"ctrl\":false,\"shift\":true,\"repeat\":true,"
            ),
            "{}",
            String::from_utf8_lossy(&json)
        );
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["key"], "z");
        assert_eq!(value["alt"], true);
        assert_eq!(value["ctrl"], false);
        assert_eq!(value["shift"], true);
        assert_eq!(value["repeat"], true);
        // The pointer context is repeated for a key event.
        assert_eq!(value["lat"], 52.5);
        assert_eq!(value["lon"], 13.4);

        // A tiny limit refuses instead of returning a cut JSON document.
        assert!(map_mode_event_json(&escape, &context, 4).is_none());
    }

    #[test]
    fn a_map_mode_event_carries_the_host_hover_target() {
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        let mut event = mode_event(MapModeEventKind::Move);
        assert!(
            serde_json::from_slice::<serde_json::Value>(
                &map_mode_event_json(&event, &context, MAX_INPUT_BYTES).unwrap()
            )
            .unwrap()["hover"]
                .is_null(),
            "no target is null, not an absent field"
        );

        event.hover = Some(HoverTarget::Node {
            id: 7,
            lat: 52.5,
            lon: 13.4,
        });
        let value: serde_json::Value =
            serde_json::from_slice(&map_mode_event_json(&event, &context, MAX_INPUT_BYTES).unwrap())
                .unwrap();
        assert_eq!(
            value["hover"],
            serde_json::json!({"kind":"node","id":7,"lat":52.5,"lon":13.4})
        );

        event.hover = Some(HoverTarget::Way {
            id: 9,
            segment: 2,
            lat: 52.5001,
            lon: 13.4001,
        });
        let value: serde_json::Value =
            serde_json::from_slice(&map_mode_event_json(&event, &context, MAX_INPUT_BYTES).unwrap())
                .unwrap();
        assert_eq!(
            value["hover"],
            serde_json::json!({"kind":"way","id":9,"segment":2,"lat":52.5001,"lon":13.4001})
        );
    }

    #[test]
    fn hostile_map_mode_answers_are_refused_without_panicking() {
        // Unknown op and missing fields are structural garbage: the whole
        // answer is rejected (fatal), never half-applied.
        for bad in [
            br#"{"ops":[{"op":"teleport"}]}"#.as_slice(),
            br#"{"ops":[{"op":"add_node","lon":2}]}"#.as_slice(),
            br#"{"ops":[{"op":"add_way"}]}"#.as_slice(),
            br#"{"ops":[{"op":"delete","type":"node"}]}"#.as_slice(),
        ] {
            let error = parse_map_mode_result(bad).unwrap_err();
            assert!(error.is_fatal(), "{error} must reject the guest answer");
        }

        // Out-of-range JSON numbers are rejected by the JSON parser itself
        // (they cannot be represented as a finite f64), so the answer is
        // structural garbage and the guest is disabled - never a panic.
        for bad in [
            br#"{"ops":[{"op":"add_node","lat":1e999,"lon":0}]}"#.as_slice(),
            br#"{"ops":[{"op":"add_node","lat":0,"lon":-1e999}]}"#.as_slice(),
            br#"{"ops":[{"op":"add_way","nodes":[{"lat":1e999,"lon":0}]}]}"#.as_slice(),
            br#"{"ops":[{"op":"insert_node","way":1,"lat":1e999,"lon":0}]}"#.as_slice(),
            br#"{"ops":[],"cursor_angle":1e999}"#.as_slice(),
        ] {
            let error = parse_map_mode_result(bad).unwrap_err();
            assert!(error.is_fatal(), "{error} must reject the guest answer");
        }
        // An out-of-range coordinate in a range the host can still read is a
        // semantic refusal instead.
        let error = parse_map_mode_result(br#"{"ops":[{"op":"add_node","lat":91,"lon":181}]}"#)
            .unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("invalid coordinate"), "{error}");

        // A preview with over 4096 coordinates across its polylines.
        let coordinates = (0..=MAX_PREVIEW_COORDINATES)
            .map(|index| format!("[{},{}]", index % 80, index % 170))
            .collect::<Vec<_>>()
            .join(",");
        let answer = format!(r#"{{"ops":[],"preview":{{"polylines":[[{coordinates}]]}}}}"#);
        let error = parse_map_mode_result(answer.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("coordinates"), "{error}");

        // An add_way over the node limit.
        let nodes = (0..=MAX_MAP_MODE_WAY_NODES)
            .map(|index| format!("{{\"lat\":{},\"lon\":{}}}", index % 80, index % 170))
            .collect::<Vec<_>>()
            .join(",");
        let answer = format!(r#"{{"ops":[{{"op":"add_way","nodes":[{nodes}]}}]}}"#);
        let error = parse_map_mode_result(answer.as_bytes()).unwrap_err();
        assert!(!error.is_fatal());
        assert!(error.message().contains("nodes"), "{error}");

        // A status of 2000 characters is truncated to the documented cap.
        let long = "s".repeat(2000);
        let answer = format!(r#"{{"ops":[],"status":"{long}"}}"#);
        let result = parse_map_mode_result(answer.as_bytes()).unwrap();
        let status = result.status.expect("a status");
        assert_eq!(status.chars().count(), MAX_MAP_MODE_STATUS_CHARS);

        // A cursor angle of 1e9 is normalised into one turn.
        let result = parse_map_mode_result(br#"{"ops":[],"cursor_angle":1e9}"#).unwrap();
        let angle = result.cursor_angle.expect("an angle");
        assert!(angle.is_finite() && (0.0..360.0).contains(&angle), "{angle}");
    }

    #[test]
    fn address_node_parents_are_collected_in_one_pass() {
        let mut data = DataSet::default();
        for id in 1..=MAX_ADDRESS_NODES as i64 {
            let mut node = Node::new(id, 52.0 + id as f64 / 100_000.0, 13.0);
            node.tags.put("addr:housenumber", id.to_string());
            data.insert_node(node);
        }
        for id in 1..=20_000i64 {
            let mut relation = Relation::new(id);
            relation.members.push(crate::model::Member {
                kind: "node".to_owned(),
                id: id % MAX_ADDRESS_NODES as i64 + 1,
                role: format!("r{id}"),
            });
            data.insert_relation(relation);
        }
        let context = PluginContext::new(&data);
        let started = std::time::Instant::now();
        let json = address_nodes_json(&context);
        let elapsed = started.elapsed();
        assert!(json.contains("\"address_nodes\""));
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "serialising 500 address nodes over 20k relations took {elapsed:?}"
        );
    }

    #[test]
    fn a_guest_that_answers_then_traps_is_disabled_after_the_good_event() {
        let modes = r#"[{"id":"m","name":"M","icon":"buildings"}]"#;
        let answer = r#"{"ops":[],"status":"first","consumed":true}"#;
        let source = format!(
            r#"
(module
  (memory (export "memory") 1 2)
  (data (i32.const 1024) "probe")
  (data (i32.const 1032) "Probe plugin")
  (data (i32.const 2048) "{modes}")
  (data (i32.const 4096) "{answer}")
  (global $calls (mut i32) (i32.const 0))
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000005))
  (func (export "plugin_name") (result i64) (i64.const 0x04080000000C))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) {modes_result})
  (func (export "map_mode_event") (param i32 i32) (result i64)
    (if (result i64) (i32.eqz (global.get $calls))
      (then
        (global.set $calls (i32.const 1))
        {answer_result})
      (else (unreachable))))
)"#,
            modes = escaped(modes),
            answer = escaped(answer),
            modes_result = packed(2048, modes.len()),
            answer_result = packed(4096, answer.len()),
        );
        let plugin = plugin(&source);
        let data = DataSet::default();
        let context = PluginContext::new(&data);
        // The first event is a good answer.
        let first = plugin.map_mode_event(&mode_event(MapModeEventKind::Press), &context);
        assert_eq!(first.status.as_deref(), Some("first"));
        assert!(plugin.disabled_reason().is_none());
        // The second traps: the event is refused and the guest is disabled.
        let second = plugin.map_mode_event(&mode_event(MapModeEventKind::Press), &context);
        assert!(second.ops.is_empty());
        assert!(second.status.is_some());
        let reason = plugin.disabled_reason().expect("disabled after the trap");
        assert!(
            reason.contains("trapped") || reason.contains("unreachable"),
            "{reason}"
        );
        // Later events stay no-ops, with no new instantiation.
        let later = plugin.map_mode_event(&mode_event(MapModeEventKind::Release), &context);
        assert!(later.ops.is_empty());
    }
}
