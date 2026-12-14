//! Autosave, crash recovery and startup session restore.
//!
//! JOSM keeps a small `autosave` directory next to its preferences; ROSM does
//! the same so an editor that is killed (or whose machine loses power) can
//! offer the unsaved layers back on the next start. The directory holds one
//! OSM XML file per modified data layer plus a manifest:
//!
//! ```text
//! rosm-autosave 1
//! layer
//! file layer-00.osm
//! time 1765000000
//! name OSM data 2
//! source /data/berlin.osm
//! active true
//! ```
//!
//! The manifest is the only state the startup recovery needs: an entry whose
//! file still exists was never saved or discarded, so it is offered back. An
//! entry whose source file is newer than the autosave snapshot is already
//! saved and is dropped instead (`is_superseded`).
//!
//! The periodic writer runs on a background thread. The UI thread only clones
//! the modified layers and queues a snapshot, so a big data set never stalls a
//! frame. Each queued job carries a generation; a cleanup (save/discard) bumps
//! the generation so an older queued write cannot resurrect deleted files.
//!
//! The same module owns the startup session prompt. [`Session`] already knows
//! how to describe the open data layers; [`RestorePolicy`] decides whether the
//! next start reopens them silently, asks, or ignores the stored session.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::app::RosmApp;
use crate::osm::DataSet;
use crate::session::Session;

pub const MANIFEST_FILE: &str = "manifest.txt";
pub const HEADER: &str = "rosm-autosave";
pub const VERSION: &str = "1";

/// One modified layer in the autosave directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutosaveEntry {
    /// File name inside the autosave directory.
    pub file: String,
    /// Unix timestamp (seconds) of the snapshot.
    pub timestamp: u64,
    /// The layer name shown in the recovery dialog.
    pub layer_name: String,
    /// The layer's original file, when it had one.
    pub source: Option<String>,
    /// Whether this was the active layer.
    pub active: bool,
}

impl AutosaveEntry {
    /// The absolute file inside `dir`.
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(&self.file)
    }

    /// Seconds since this snapshot was written.
    pub fn age_seconds(&self, now: u64) -> u64 {
        now.saturating_sub(self.timestamp)
    }

    /// A short human age such as `3 min ago`.
    pub fn age_label(&self, now: u64) -> String {
        age_label(self.age_seconds(now))
    }
}

/// The autosave manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutosaveManifest {
    pub entries: Vec<AutosaveEntry>,
}

impl AutosaveManifest {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{HEADER} {VERSION}\n");
        for entry in &self.entries {
            out.push_str("layer\n");
            out.push_str(&format!("file {}\n", entry.file));
            out.push_str(&format!("time {}\n", entry.timestamp));
            out.push_str(&format!("name {}\n", entry.layer_name));
            if let Some(source) = &entry.source {
                out.push_str(&format!("source {source}\n"));
            }
            out.push_str(&format!("active {}\n", entry.active));
        }
        out
    }

    /// Parses a manifest, ignoring unknown keys and keeping the entries that
    /// have at least a file name.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut manifest = Self::default();
        let mut header = false;
        let mut current: Option<AutosaveEntry> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, rest) = line
                .split_once(char::is_whitespace)
                .map(|(key, rest)| (key, rest.trim()))
                .unwrap_or((line, ""));
            match key {
                HEADER => {
                    if rest != VERSION {
                        return Err(format!("Unsupported autosave version {rest:?}"));
                    }
                    header = true;
                }
                "layer" => {
                    if let Some(entry) = current.take() {
                        if !entry.file.is_empty() {
                            manifest.entries.push(entry);
                        }
                    }
                    current = Some(AutosaveEntry {
                        file: String::new(),
                        timestamp: 0,
                        layer_name: String::new(),
                        source: None,
                        active: false,
                    });
                }
                "file" if !rest.is_empty() => {
                    if let Some(entry) = current.as_mut() {
                        entry.file = rest.to_owned();
                    }
                }
                "time" => {
                    if let Some(entry) = current.as_mut()
                        && let Ok(value) = rest.parse()
                    {
                        entry.timestamp = value;
                    }
                }
                "name" => {
                    if let Some(entry) = current.as_mut() {
                        entry.layer_name = rest.to_owned();
                    }
                }
                "source" if !rest.is_empty() => {
                    if let Some(entry) = current.as_mut() {
                        entry.source = Some(rest.to_owned());
                    }
                }
                "active" => {
                    if let Some(entry) = current.as_mut() {
                        entry.active = rest != "false";
                    }
                }
                _ => {}
            }
        }
        if let Some(entry) = current.take()
            && !entry.file.is_empty()
        {
            manifest.entries.push(entry);
        }
        if !header {
            return Err("Not a ROSM autosave manifest (missing the rosm-autosave header)".to_owned());
        }
        Ok(manifest)
    }
}

/// The entries a startup can offer back: the file still exists and a later
/// save of the source has not made the snapshot redundant.
pub fn stale_entries(manifest: &AutosaveManifest, dir: &Path) -> Vec<AutosaveEntry> {
    manifest
        .entries
        .iter()
        .filter(|entry| entry.path(dir).is_file() && !is_superseded(entry))
        .cloned()
        .collect()
}

/// True when the layer's source file was written after the autosave snapshot,
/// so the snapshot holds nothing that is not already on disk.
pub fn is_superseded(entry: &AutosaveEntry) -> bool {
    let Some(source) = &entry.source else {
        return false;
    };
    let Ok(metadata) = fs::metadata(source) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let Ok(modified) = modified.duration_since(UNIX_EPOCH) else {
        return false;
    };
    modified.as_secs() > entry.timestamp
}

/// The rows the recovery dialog shows and the user's include checkboxes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub recover: Vec<AutosaveEntry>,
    pub discard: Vec<AutosaveEntry>,
}

/// Splits the offered entries into the ones to load and the ones to delete.
/// A missing checkbox means "keep", matching the dialog's all-checked default.
pub fn plan_recovery(entries: &[AutosaveEntry], checked: &[bool]) -> RecoveryPlan {
    let mut plan = RecoveryPlan::default();
    for (index, entry) in entries.iter().enumerate() {
        if checked.get(index).copied().unwrap_or(true) {
            plan.recover.push(entry.clone());
        } else {
            plan.discard.push(entry.clone());
        }
    }
    plan
}

/// What to do with the stored session on the next start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestorePolicy {
    Always,
    #[default]
    Ask,
    Never,
}

impl RestorePolicy {
    pub const ALL: [Self; 3] = [Self::Always, Self::Ask, Self::Never];

    pub fn key(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Always => "Always restore",
            Self::Ask => "Ask",
            Self::Never => "Never restore",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Ask,
        }
    }
}

/// The startup decision for a stored session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreDecision {
    Restore,
    Ask,
    Skip,
}

pub fn restore_decision(policy: RestorePolicy, has_session: bool) -> RestoreDecision {
    if !has_session {
        return RestoreDecision::Skip;
    }
    match policy {
        RestorePolicy::Always => RestoreDecision::Restore,
        RestorePolicy::Ask => RestoreDecision::Ask,
        RestorePolicy::Never => RestoreDecision::Skip,
    }
}

/// Seconds since the Unix epoch, saturating at zero for clocks before it.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// A short human age label.
pub fn age_label(seconds: u64) -> String {
    match seconds {
        0..=30 => "just now".to_owned(),
        31..=90 => "1 min ago".to_owned(),
        91..=3599 => format!("{} min ago", seconds / 60),
        3600..=7199 => "1 h ago".to_owned(),
        7200..=86_399 => format!("{} h ago", seconds / 3600),
        86_400..=172_799 => "1 day ago".to_owned(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

/// `$XDG_DATA_HOME/rosm/autosave`, else `$HOME/.local/share/rosm/autosave`.
/// `ROSM_AUTOSAVE_DIR` overrides both (used by tests and portable installs).
pub fn default_autosave_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("ROSM_AUTOSAVE_DIR")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    let data = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })?;
    Some(data.join("rosm").join("autosave"))
}

/// Reads a manifest; a missing file is an empty manifest rather than an error.
pub fn read_manifest(dir: &Path) -> Result<AutosaveManifest, String> {
    let path = dir.join(MANIFEST_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => AutosaveManifest::parse(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(AutosaveManifest::default()),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

/// Writes the manifest atomically.
pub fn write_manifest(dir: &Path, manifest: &AutosaveManifest) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    atomic_write(&dir.join(MANIFEST_FILE), manifest.to_text().as_bytes())
        .map_err(|error| format!("Could not write the autosave manifest: {error}"))
}

/// Writes every layer file and then the manifest, removing layer files that
/// are no longer listed. Used by the background writer and by tests.
pub fn write_snapshot(
    dir: &Path,
    manifest: &AutosaveManifest,
    layers: &[(String, DataSet)],
) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    let keep: std::collections::HashSet<&str> =
        manifest.entries.iter().map(|entry| entry.file.as_str()).collect();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with("layer-") && !keep.contains(name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    for (file, data) in layers {
        let text = rosm_core::xml::write_string(data);
        atomic_write(&dir.join(file), text.as_bytes())
            .map_err(|error| format!("Could not write autosave {file}: {error}"))?;
    }
    write_manifest(dir, manifest)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("autosave");
    let temporary = path.with_file_name(format!(".{file_name}.tmp"));
    fs::write(&temporary, bytes)?;
    match fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Removes the manifest and every autosave layer file.
pub fn clear_directory(dir: &Path) -> Result<(), String> {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name == MANIFEST_FILE || name.starts_with("layer-") || name.starts_with(".layer-") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct AutosaveJob {
    dir: PathBuf,
    generation: u64,
    manifest: AutosaveManifest,
    layers: Vec<(String, DataSet)>,
}

/// The periodic writer and its persisted choices.
pub struct AutosaveState {
    pub enabled: bool,
    /// Seconds between periodic snapshots.
    pub interval_secs: u64,
    pub restore_policy: RestorePolicy,
    /// Explicit directory for tests and portable runs (overrides the default).
    pub dir_override: Option<PathBuf>,
    /// When the last snapshot was queued.
    pub last: Option<Instant>,
    /// The last writer result, for the Preferences tab.
    pub last_result: Option<String>,
    /// Bumped by cleanup so queued snapshots cannot undo a discard.
    pub generation: u64,
    sender: Option<Sender<AutosaveJob>>,
    results: Option<Receiver<(u64, Result<usize, String>)>>,
}

impl Default for AutosaveState {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 300,
            restore_policy: RestorePolicy::Ask,
            dir_override: None,
            last: None,
            last_result: None,
            generation: 0,
            sender: None,
            results: None,
        }
    }
}

/// The startup recovery/session dialogs.
#[derive(Default)]
pub struct RecoveryState {
    pub dialog: bool,
    pub dir: Option<PathBuf>,
    pub entries: Vec<AutosaveEntry>,
    pub checked: Vec<bool>,
    pub message: Option<String>,
    pub error: Option<String>,
    /// The stored session waiting for the Ask policy.
    pub session_prompt: bool,
    pub session_path: Option<PathBuf>,
    pub session: Option<Session>,
}

struct PendingSnapshot {
    index: usize,
    revision: u64,
    active: bool,
    name: String,
    source: Option<String>,
    data: DataSet,
}

fn file_name(index: usize) -> String {
    format!("layer-{index:02}.osm")
}

impl RosmApp {
    /// The directory autosave writes to, honouring the per-app override.
    pub fn autosave_dir(&self) -> Option<PathBuf> {
        self.backup
            .dir_override
            .clone()
            .or_else(default_autosave_dir)
    }

    /// Whether any data layer has unsaved edits.
    pub fn has_unsaved_work(&self) -> bool {
        self.dirty || self.data_layers.items.iter().enumerate().any(|(index, layer)| {
            index != self.data_layers.active && layer.dirty
        })
    }

    /// Snapshots whose revision has not been autosaved yet. A layer that did
    /// not change since the last write is skipped, so an editor left open for
    /// hours does not rewrite the same file every interval.
    fn pending_snapshots(&self) -> Vec<PendingSnapshot> {
        let active = self.data_layers.active;
        let mut pending = Vec::new();
        for (index, layer) in self.data_layers.items.iter().enumerate() {
            let (dirty, revision, source, data) = if index == active {
                if !self.dirty {
                    continue;
                }
                (
                    true,
                    self.editor.revision(),
                    self.source.clone(),
                    self.editor.data.deep_clone(),
                )
            } else {
                if !layer.dirty {
                    continue;
                }
                let Some(editor) = layer.editor() else {
                    continue;
                };
                (
                    true,
                    editor.revision(),
                    layer.source.clone(),
                    editor.data.deep_clone(),
                )
            };
            if !dirty || layer.autosaved_revision == Some(revision) {
                continue;
            }
            pending.push(PendingSnapshot {
                index,
                revision,
                active: index == active,
                name: layer.name.clone(),
                source: source.map(|path| path.display().to_string()),
                data,
            });
        }
        pending
    }

    fn manifest_for(pending: &[PendingSnapshot], now: u64) -> AutosaveManifest {
        AutosaveManifest {
            entries: pending
                .iter()
                .map(|snapshot| AutosaveEntry {
                    file: file_name(snapshot.index),
                    timestamp: now,
                    layer_name: snapshot.name.clone(),
                    source: snapshot.source.clone(),
                    active: snapshot.active,
                })
                .collect(),
        }
    }

    fn mark_autosaved(&mut self, marks: &[(usize, u64)]) {
        for (index, revision) in marks {
            if let Some(layer) = self.data_layers.items.get_mut(*index) {
                layer.autosaved_revision = Some(*revision);
            }
        }
    }

    fn clear_autosave_marks(&mut self) {
        for layer in &mut self.data_layers.items {
            layer.autosaved_revision = None;
        }
    }

    fn ensure_autosave_worker(&mut self) {
        if self.backup.sender.is_some() {
            return;
        }
        let (job_sender, job_receiver) = mpsc::channel();
        let (result_sender, result_receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("rosm-autosave".to_owned())
            .spawn(move || autosave_worker(job_receiver, result_sender));
        if spawned.is_ok() {
            self.backup.sender = Some(job_sender);
            self.backup.results = Some(result_receiver);
        }
    }

    /// Writes the modified layers synchronously. Returns the number of layers
    /// written; zero when nothing changed or autosave is disabled.
    pub fn autosave_now(&mut self) -> Result<usize, String> {
        if !self.persist_ui_settings {
            // Scripted/headless runs must not write the user's autosave dir.
            return Ok(0);
        }
        if !self.backup.enabled {
            return Ok(0);
        }
        self.write_pending_snapshots()
    }

    /// Writes the modified layers before a restart, even when the periodic
    /// autosave is turned off: the next start offers them in the recovery
    /// dialog instead of losing the edits with the old process.
    pub fn autosave_for_restart(&mut self) -> Result<usize, String> {
        if !self.persist_ui_settings {
            return Ok(0);
        }
        self.write_pending_snapshots()
    }

    fn write_pending_snapshots(&mut self) -> Result<usize, String> {
        let Some(dir) = self.autosave_dir() else {
            return Err("There is no autosave directory".to_owned());
        };
        let pending = self.pending_snapshots();
        if pending.is_empty() {
            return Ok(0);
        }
        let now = unix_now();
        let manifest = Self::manifest_for(&pending, now);
        let marks: Vec<(usize, u64)> = pending
            .iter()
            .map(|snapshot| (snapshot.index, snapshot.revision))
            .collect();
        let layers: Vec<(String, DataSet)> = pending
            .into_iter()
            .map(|snapshot| (file_name(snapshot.index), snapshot.data))
            .collect();
        write_snapshot(&dir, &manifest, &layers)?;
        self.mark_autosaved(&marks);
        self.backup.last = Some(Instant::now());
        self.backup.last_result = Some(format!(
            "Autosaved {} layer(s) at {}",
            layers.len(),
            dir.display()
        ));
        Ok(layers.len())
    }

    /// Queues a snapshot on the background writer. Returns whether a write was
    /// started.
    pub fn dispatch_autosave(&mut self) -> bool {
        if !self.persist_ui_settings {
            return false;
        }
        if !self.backup.enabled {
            return false;
        }
        let Some(dir) = self.autosave_dir() else {
            return false;
        };
        let pending = self.pending_snapshots();
        if pending.is_empty() {
            return false;
        }
        let now = unix_now();
        let manifest = Self::manifest_for(&pending, now);
        let marks: Vec<(usize, u64)> = pending
            .iter()
            .map(|snapshot| (snapshot.index, snapshot.revision))
            .collect();
        let layers: Vec<(String, DataSet)> = pending
            .into_iter()
            .map(|snapshot| (file_name(snapshot.index), snapshot.data))
            .collect();
        let count = layers.len();
        self.ensure_autosave_worker();
        let Some(sender) = self.backup.sender.as_ref() else {
            return false;
        };
        self.backup.generation += 1;
        let generation = self.backup.generation;
        if sender
            .send(AutosaveJob {
                dir,
                generation,
                manifest,
                layers,
            })
            .is_err()
        {
            self.backup.sender = None;
            self.backup.results = None;
            return false;
        }
        self.mark_autosaved(&marks);
        self.backup.last = Some(Instant::now());
        self.backup.last_result = Some(format!(
            "Autosaving {count} layer(s) in the background"
        ));
        true
    }

    /// Called once per frame: starts a background snapshot when the interval
    /// has elapsed and there are modifications.
    pub fn autosave_tick(&mut self) {
        if !self.persist_ui_settings {
            return;
        }
        if !self.backup.enabled {
            return;
        }
        // Tests and headless demos have no settings path; never touch the real
        // home directory for them. An explicit directory always opts in.
        if self.settings_path.is_none() && self.backup.dir_override.is_none() {
            return;
        }
        if !self.has_unsaved_work() {
            return;
        }
        let interval = Duration::from_secs(self.backup.interval_secs.max(10));
        if let Some(last) = self.backup.last
            && last.elapsed() < interval
        {
            return;
        }
        self.dispatch_autosave();
    }

    /// Collects background writer results and rolls back the "already
    /// autosaved" marks after an error, so the next tick retries.
    pub fn poll_autosave(&mut self) {
        let mut received = Vec::new();
        if let Some(receiver) = self.backup.results.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(result) => received.push(result),
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
                }
            }
        }
        for (generation, result) in received {
            if generation < self.backup.generation {
                continue;
            }
            match result {
                Ok(count) => {
                    self.backup.last_result = Some(format!("Autosaved {count} layer(s)"));
                }
                Err(error) => {
                    self.clear_autosave_marks();
                    self.backup.last_result = Some(error.clone());
                    self.shell.set_status(self.shell.tf("Autosave failed: {0}", &[&error]));
                }
            }
        }
    }

    /// Deletes the autosave directory contents. A queued older snapshot is
    /// discarded through the generation counter.
    pub fn clear_autosave(&mut self) {
        if !self.persist_ui_settings {
            return;
        }
        let Some(dir) = self.autosave_dir() else {
            return;
        };
        self.backup.generation += 1;
        let generation = self.backup.generation;
        // Delete now so a quit right after a discard cannot leave the files
        // behind; the queued empty job stops an older write from recreating
        // them while the app is still running.
        let _ = clear_directory(&dir);
        self.ensure_autosave_worker();
        if let Some(sender) = self.backup.sender.as_ref() {
            let _ = sender.send(AutosaveJob {
                dir,
                generation,
                manifest: AutosaveManifest::default(),
                layers: Vec::new(),
            });
        }
        self.clear_autosave_marks();
        self.backup.last_result = Some("Autosave files deleted".to_owned());
    }

    /// Cleans up after a save: when every layer is clean the stale autosave
    /// files have no purpose any more.
    pub fn cleanup_autosave_if_clean(&mut self) {
        if !self.persist_ui_settings {
            return;
        }
        if !self.has_unsaved_work() {
            self.clear_autosave();
        }
    }

    /// Startup: reads the autosave manifest and offers any crash leftovers.
    /// Also applies the session restore policy.
    pub fn startup_check(&mut self) {
        self.check_autosave_recovery();
        self.check_session_restore();
    }

    fn check_autosave_recovery(&mut self) {
        let Some(dir) = self.autosave_dir() else {
            return;
        };
        let manifest = match read_manifest(&dir) {
            Ok(manifest) => manifest,
            Err(error) => {
                self.recovery.error = Some(error);
                return;
            }
        };
        let entries = stale_entries(&manifest, &dir);
        if entries.is_empty() {
            return;
        }
        self.recovery.checked = vec![true; entries.len()];
        self.recovery.entries = entries;
        self.recovery.dir = Some(dir);
        self.recovery.dialog = true;
        self.recovery.message = Some(
            "ROSM did not close normally. These layers still have unsaved changes.".to_owned(),
        );
    }

    fn check_session_restore(&mut self) {
        // A restarted child restores the session the old process wrote, even
        // when a file argument or the Never policy would normally skip it.
        if let Some(path) = std::env::var_os(crate::restart::RESTORE_SESSION_ENV) {
            let path = std::path::PathBuf::from(path);
            if let Err(error) = self.load_session(&path) {
                self.recovery.error =
                    Some(format!("Could not restore the restarted session: {error}"));
            }
            return;
        }
        if self.started_with_file {
            return;
        }
        let Some(path) = crate::session::default_session_path() else {
            return;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        let Ok(session) = Session::parse(&text) else {
            return;
        };
        if !session.has_content() {
            return;
        }
        match restore_decision(self.backup.restore_policy, true) {
            RestoreDecision::Restore => {
                if let Err(error) = self.load_session(&path) {
                    self.recovery.error = Some(format!("Could not restore the session: {error}"));
                }
            }
            RestoreDecision::Ask => {
                self.recovery.session_path = Some(path);
                self.recovery.session = Some(session);
                self.recovery.session_prompt = true;
            }
            RestoreDecision::Skip => {}
        }
    }

    /// The recovery dialog's primary button: load the checked layers as
    /// normal data layers and delete their snapshot files.
    pub fn recover_selected(&mut self) {
        let Some(dir) = self.autosave_dir() else {
            return;
        };
        let entries = self.recovery.entries.clone();
        let plan = plan_recovery(&entries, &self.recovery.checked);
        let mut remaining = Vec::new();
        let mut loaded = 0;
        let mut errors = Vec::new();
        for entry in plan.recover {
            let path = entry.path(&dir);
            match crate::app::read_osm_file(&path) {
                Ok(data) => {
                    let name = if entry.layer_name.is_empty() {
                        entry.file.clone()
                    } else {
                        entry.layer_name.clone()
                    };
                    let index = self.add_data_layer_from_data(name, data);
                    if let Some(source) = &entry.source {
                        let source = PathBuf::from(source);
                        if let Some(layer) = self.data_layers.items.get_mut(index) {
                            layer.source = Some(source.clone());
                        }
                        self.source = Some(source);
                    }
                    if let Some(layer) = self.data_layers.items.get_mut(index) {
                        layer.dirty = true;
                    }
                    self.dirty = true;
                    loaded += 1;
                    let _ = fs::remove_file(&path);
                }
                Err(error) => {
                    errors.push(format!("{}: {error}", path.display()));
                    remaining.push(entry);
                }
            }
        }
        for entry in plan.discard {
            let _ = fs::remove_file(entry.path(&dir));
        }
        if remaining.is_empty() {
            let _ = fs::remove_file(dir.join(MANIFEST_FILE));
        } else {
            let _ = write_manifest(&dir, &AutosaveManifest { entries: remaining.clone() });
        }
        self.recovery.checked = vec![true; remaining.len()];
        self.recovery.entries = remaining;
        self.recovery.dialog = !self.recovery.entries.is_empty();
        if errors.is_empty() {
            self.recovery.message = Some(format!("Recovered {loaded} layer(s)"));
            self.recovery.error = None;
            self.shell.set_status(self.shell.tf("Recovered {0} autosaved layer(s)", &[&loaded]));
        } else {
            self.recovery.error = Some(errors.join("; "));
        }
    }

    /// The recovery dialog's discard button: delete every offered snapshot.
    pub fn discard_recovery(&mut self) {
        let Some(dir) = self.autosave_dir() else {
            return;
        };
        for entry in &self.recovery.entries {
            let _ = fs::remove_file(entry.path(&dir));
        }
        let _ = fs::remove_file(dir.join(MANIFEST_FILE));
        self.recovery.entries.clear();
        self.recovery.checked.clear();
        self.recovery.dialog = false;
        self.recovery.message = Some("Discarded the autosaved layers".to_owned());
        self.shell.set_status(self.shell.t("Discarded the autosaved layers"));
    }

    /// Dismisses the recovery dialog without touching the files; the next
    /// start offers them again.
    pub fn later_recovery(&mut self) {
        self.recovery.dialog = false;
    }

    /// The session prompt's Restore button.
    pub fn restore_session(&mut self) {
        let path = self.recovery.session_path.clone();
        self.recovery.session_prompt = false;
        self.recovery.session = None;
        let Some(path) = path else {
            return;
        };
        match self.load_session(&path) {
            Ok(()) => {
                self.recovery.error = None;
                self.recovery.message =
                    Some(format!("Restored the session from {}", path.display()));
            }
            Err(error) => {
                self.recovery.error = Some(format!("Could not restore the session: {error}"));
            }
        }
    }

    /// The session prompt's "Not now" button.
    pub fn skip_session_restore(&mut self) {
        self.recovery.session_prompt = false;
        self.recovery.session = None;
    }

    /// Persists the session and the last unsaved layer snapshots on a graceful
    /// exit. Called from `eframe::App::on_exit`.
    pub fn finish_session(&mut self) {
        if !self.persist_ui_settings {
            return;
        }
        if self.backup.restore_policy != RestorePolicy::Never
            && let Some(path) = self
                .recovery
                .session_path
                .clone()
                .or_else(crate::session::default_session_path)
        {
            let text = Session::from_app(self).to_text();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::write(&path, text).is_err() {
                eprintln!(
                    "warning: could not write the session to {}",
                    path.display()
                );
            }
        }
        if self.backup.enabled && self.has_unsaved_work()
            && let Err(error) = self.autosave_now()
        {
            eprintln!("warning: could not autosave on exit: {error}");
        }
    }
}

fn autosave_worker(
    jobs: Receiver<AutosaveJob>,
    results: Sender<(u64, Result<usize, String>)>,
) {
    let mut latest = 0;
    loop {
        let Ok(mut job) = jobs.recv() else {
            return;
        };
        // A newer snapshot supersedes every queued one.
        while let Ok(next) = jobs.try_recv() {
            job = next;
        }
        if job.generation < latest {
            continue;
        }
        latest = job.generation;
        let count = job.layers.len();
        // A discard queues an empty job: clearing must not recreate an empty
        // manifest after the files were already deleted.
        let result = if job.manifest.is_empty() && job.layers.is_empty() {
            clear_directory(&job.dir).map(|()| 0)
        } else {
            write_snapshot(&job.dir, &job.manifest, &job.layers).map(|()| count)
        };
        let _ = results.send((job.generation, result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-autosave-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn entry(file: &str, timestamp: u64, source: Option<&str>) -> AutosaveEntry {
        AutosaveEntry {
            file: file.to_owned(),
            timestamp,
            layer_name: "OSM data".to_owned(),
            source: source.map(str::to_owned),
            active: true,
        }
    }

    #[test]
    fn the_manifest_round_trips() {
        let manifest = AutosaveManifest {
            entries: vec![
                AutosaveEntry {
                    file: "layer-00.osm".to_owned(),
                    timestamp: 1_765_000_000,
                    layer_name: "Hauptstraße survey".to_owned(),
                    source: Some("/data/berlin.osm".to_owned()),
                    active: true,
                },
                AutosaveEntry {
                    file: "layer-01.osm".to_owned(),
                    timestamp: 1_765_000_100,
                    layer_name: "OSM data 2".to_owned(),
                    source: None,
                    active: false,
                },
            ],
        };
        let text = manifest.to_text();
        assert!(text.starts_with("rosm-autosave 1\n"));
        assert_eq!(AutosaveManifest::parse(&text).unwrap(), manifest);
        assert!(text.contains("name Hauptstraße survey"), "{text}");
    }

    #[test]
    fn a_manifest_needs_the_header_and_ignores_unknown_keys() {
        assert!(AutosaveManifest::parse("layer\nfile x.osm\n").is_err());
        let parsed = AutosaveManifest::parse(
            "rosm-autosave 1\nfuture 1\nlayer\nfile layer-00.osm\nname A\nbogus x\n",
        )
        .unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].file, "layer-00.osm");
        assert_eq!(parsed.entries[0].layer_name, "A");
    }

    #[test]
    fn stale_detection_keeps_existing_files_and_drops_saved_ones() {
        let dir = scratch_dir("stale");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("layer-00.osm"), "<osm version='0.6'/>").unwrap();
        let source = dir.join("saved.osm");
        fs::write(&source, "<osm version='0.6'/>").unwrap();

        let manifest = AutosaveManifest {
            entries: vec![
                entry("layer-00.osm", unix_now(), None),
                // The file is missing: nothing to recover.
                entry("layer-01.osm", unix_now(), None),
                // The source was written after the snapshot: already saved.
                entry(
                    "layer-02.osm",
                    1,
                    Some(source.to_str().unwrap()),
                ),
            ],
        };
        fs::write(dir.join("layer-02.osm"), "<osm version='0.6'/>").unwrap();
        let stale = stale_entries(&manifest, &dir);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].file, "layer-00.osm");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snapshot_writes_layers_and_manifest_and_removes_orphans() {
        let dir = scratch_dir("snapshot");
        let data: DataSet = rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.5' lon='13.4'/></osm>",
        );
        let manifest = AutosaveManifest {
            entries: vec![entry("layer-00.osm", unix_now(), None)],
        };
        write_snapshot(&dir, &manifest, &[("layer-00.osm".to_owned(), data)]).unwrap();
        assert!(dir.join("layer-00.osm").is_file());
        assert_eq!(read_manifest(&dir).unwrap(), manifest);

        // A second snapshot without the old layer removes its orphan file.
        let empty = AutosaveManifest::default();
        write_snapshot(&dir, &empty, &[]).unwrap();
        assert!(!dir.join("layer-00.osm").exists());
        assert!(read_manifest(&dir).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_plan_honours_the_checkboxes() {
        let entries = vec![
            entry("layer-00.osm", 10, None),
            entry("layer-01.osm", 20, None),
            entry("layer-02.osm", 30, None),
        ];
        let plan = plan_recovery(&entries, &[true, false, true]);
        assert_eq!(plan.recover.len(), 2);
        assert_eq!(plan.discard.len(), 1);
        assert_eq!(plan.discard[0].file, "layer-01.osm");
        // A short checkbox list keeps the remaining rows selected.
        let plan = plan_recovery(&entries, &[]);
        assert_eq!(plan.recover.len(), 3);
    }

    #[test]
    fn restore_policy_decides_between_restore_ask_and_skip() {
        assert_eq!(
            restore_decision(RestorePolicy::Always, true),
            RestoreDecision::Restore
        );
        assert_eq!(
            restore_decision(RestorePolicy::Ask, true),
            RestoreDecision::Ask
        );
        assert_eq!(
            restore_decision(RestorePolicy::Never, true),
            RestoreDecision::Skip
        );
        for policy in RestorePolicy::ALL {
            assert_eq!(restore_decision(policy, false), RestoreDecision::Skip);
            assert_eq!(RestorePolicy::from_key(policy.key()), policy);
        }
        assert_eq!(RestorePolicy::default(), RestorePolicy::Ask);
        assert_eq!(RestorePolicy::from_key("nonsense"), RestorePolicy::Ask);
    }

    #[test]
    fn ages_are_labelled_in_words() {
        assert_eq!(age_label(0), "just now");
        assert_eq!(age_label(60), "1 min ago");
        assert_eq!(age_label(180), "3 min ago");
        assert_eq!(age_label(7200), "2 h ago");
        assert_eq!(age_label(3 * 86_400), "3 days ago");
    }

    fn fixture_app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ))
    }

    #[test]
    fn autosave_skips_unchanged_layers_and_cleans_up_after_a_save() {
        let dir = scratch_dir("tick");
        let mut app = fixture_app();
        app.backup.dir_override = Some(dir.clone());
        app.draw_node_at(51.0, 10.0);
        assert!(app.dirty);

        assert_eq!(app.autosave_now().unwrap(), 1);
        let manifest = read_manifest(&dir).unwrap();
        assert_eq!(manifest.entries.len(), 1);
        assert_eq!(manifest.entries[0].layer_name, "OSM data");
        assert!(dir.join("layer-00.osm").is_file());

        // Nothing changed since the snapshot: the next tick writes nothing.
        assert_eq!(app.autosave_now().unwrap(), 0);

        let source = scratch_dir("tick-saved").with_extension("osm");
        app.save_as(&source).unwrap();
        assert!(!app.dirty);
        assert!(!dir.join(MANIFEST_FILE).exists());
        assert!(!dir.join("layer-00.osm").exists());
        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_headless_run_leaves_the_autosave_dir_and_session_file_alone() {
        let dir = scratch_dir("headless");
        fs::create_dir_all(&dir).unwrap();
        let session = dir.join("session.txt");
        fs::write(dir.join("layer-00.osm"), "<osm version='0.6'/>").unwrap();
        fs::write(dir.join(MANIFEST_FILE), "rosm-autosave 1\n").unwrap();
        fs::write(&session, "rosm-session 1\n").unwrap();

        let mut app = fixture_app();
        app.backup.dir_override = Some(dir.clone());
        app.recovery.session_path = Some(session.clone());
        // The state a scripted/headless run installs.
        app.persist_ui_settings = false;
        app.draw_node_at(51.0, 10.0);
        assert!(app.dirty);

        app.autosave_tick();
        app.cleanup_autosave_if_clean();
        app.finish_session();

        assert!(dir.join("layer-00.osm").is_file(), "autosave was written");
        assert!(dir.join(MANIFEST_FILE).is_file(), "autosave was cleaned");
        assert_eq!(
            fs::read_to_string(&session).unwrap(),
            "rosm-session 1\n",
            "the session file was rewritten"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovering_loads_the_snapshot_as_a_dirty_layer() {
        let dir = scratch_dir("recover");
        let data: DataSet = rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='7' lat='51.0' lon='9.0'/></osm>",
        );
        let manifest = AutosaveManifest {
            entries: vec![AutosaveEntry {
                file: "layer-00.osm".to_owned(),
                timestamp: unix_now(),
                layer_name: "Recovered survey".to_owned(),
                source: Some("/data/survey.osm".to_owned()),
                active: true,
            }],
        };
        write_snapshot(&dir, &manifest, &[("layer-00.osm".to_owned(), data)]).unwrap();

        let mut app = fixture_app();
        app.backup.dir_override = Some(dir.clone());
        app.recovery.entries = stale_entries(&manifest, &dir);
        app.recovery.checked = vec![true];
        app.recover_selected();

        assert_eq!(app.data_layer_count(), 2);
        assert_eq!(app.active_layer_name(), "Recovered survey");
        assert_eq!(app.data().node(7).unwrap().lat, 51.0);
        assert!(app.dirty, "recovered data is unsaved");
        assert!(!dir.join("layer-00.osm").exists());
        assert!(!dir.join(MANIFEST_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discarding_deletes_the_snapshots() {
        let dir = scratch_dir("discard");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("layer-00.osm"), "<osm version='0.6'/>").unwrap();
        fs::write(dir.join(MANIFEST_FILE), "rosm-autosave 1\nlayer\nfile layer-00.osm\n")
            .unwrap();
        let mut app = fixture_app();
        app.backup.dir_override = Some(dir.clone());
        app.recovery.entries = read_manifest(&dir).unwrap().entries;
        app.recovery.checked = vec![true];
        app.discard_recovery();
        assert!(!dir.join("layer-00.osm").exists());
        assert!(!dir.join(MANIFEST_FILE).exists());
        assert!(app.recovery.entries.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
