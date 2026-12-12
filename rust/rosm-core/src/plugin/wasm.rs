//! The WASM plugin host (ADR-031).
//!
//! A guest is one WebAssembly module. The host compiles it once, checks that
//! it imports nothing but `env.log`, reads its metadata, and then instantiates
//! a fresh store for every hook call, so guest memory and globals never leak
//! from one call into the next.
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
//! `relations` (`{id,members:[{type,ref,role}],tags,deleted}`). Findings are an
//! array of `{message,description?,severity?,primitives:[{type,id}]}` and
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
//! bad module is skipped at load with a reason; a trap during a hook logs and
//! yields no findings/overlays. Neither path panics.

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

use crate::model::DataSet;
use crate::plugin::trust::{ModuleTrust, TrustPolicy, sha256_hex};
use crate::plugin::{
    ActiveLayer, MapOverlay, Plugin, PluginAction, PluginCommand, PluginContext, PluginLogLine,
    TEXT_OVERLAY_MAX_CHARS,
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
}

impl WasmError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Human-readable reason shown in Preferences and the log.
    pub fn message(&self) -> &str {
        &self.message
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
    /// The guest's private setting map, shared with every instantiation.
    settings: Arc<Mutex<BTreeMap<String, String>>>,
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
            settings: Arc::new(Mutex::new(BTreeMap::new())),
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
        let (mut store, instance) = self.instantiate()?;
        store
            .set_fuel(self.limits.max_fuel)
            .map_err(|error| WasmError::new(format!("could not set the fuel budget: {error}")))?;
        let (pointer, length) = write_guest_bytes(&mut store, &instance, &input)?;
        reserve_scratch(&mut store, &instance)?;
        let function = instance
            .get_typed_func::<(i32, i32), i64>(&store, export)
            .map_err(|_| WasmError::new(format!("missing or mistyped export `{export}`")))?;
        let packed = function
            .call(&mut store, (pointer, length))
            .map_err(|error| WasmError::new(format!("`{export}` trapped: {error}")))?;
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
            .map_err(|error| WasmError::new(format!("validate returned bad JSON: {error}")))?;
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
            .map_err(|error| WasmError::new(format!("map_overlays returned bad JSON: {error}")))?;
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
            .map_err(|error| WasmError::new(format!("commands returned bad JSON: {error}")))?;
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
        match self.run_hook("map_overlays", context) {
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
        match self.guest_commands() {
            Ok(commands) => commands,
            Err(error) => {
                self.warn("commands", &error);
                Vec::new()
            }
        }
    }

    fn run_command(&self, command: &str, context: &PluginContext<'_>) -> Vec<PluginAction> {
        match self.run_command_actions(command, context) {
            Ok(actions) => actions,
            Err(error) => {
                self.warn("run_command", &error);
                Vec::new()
            }
        }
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
        ("alloc", &[ValType::I32][..], &[ValType::I32][..]),
    ] {
        let function = match export(name) {
            Some(ExternType::Func(function)) => function,
            Some(_) => {
                return Err(WasmError::new(format!("export `{name}` is not a function")));
            }
            None if matches!(name, "plugin_description" | "commands" | "run_command") => continue,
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
        .map_err(|error| WasmError::new(format!("run_command returned bad JSON: {error}")))?;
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
}
