//! The little of the host ABI this plugin uses: settings and logging.
//!
//! The mode logic is generic over [`Host`] so it can be unit-tested natively;
//! on `wasm32` the implementation forwards to the `env` imports the ROSM host
//! provides (ADR-031/ADR-032).

use std::cell::RefCell;
use std::collections::BTreeMap;

/// Log levels, matching the host's `env.log` numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Error = 2,
    Warn = 3,
}

/// What the plugin needs from the host.
pub trait Host {
    /// One persisted setting, or `None` when the host has no such key.
    fn setting(&self, key: &str) -> Option<String>;
    /// Stores one setting; `false` when the host refused it (over a cap).
    fn set_setting(&self, key: &str, value: &str) -> bool;
    /// Appends one line to the plugin log.
    fn log(&self, level: Level, message: &str);
}

/// An in-memory host for the native tests.
#[derive(Default)]
pub struct MemoryHost {
    pub settings: RefCell<BTreeMap<String, String>>,
    pub logs: RefCell<Vec<(Level, String)>>,
}

impl MemoryHost {
    pub fn with(settings: &[(&str, &str)]) -> Self {
        let host = Self::default();
        for (key, value) in settings {
            host.settings
                .borrow_mut()
                .insert((*key).to_owned(), (*value).to_owned());
        }
        host
    }
}

impl Host for MemoryHost {
    fn setting(&self, key: &str) -> Option<String> {
        self.settings.borrow().get(key).cloned()
    }

    fn set_setting(&self, key: &str, value: &str) -> bool {
        self.settings
            .borrow_mut()
            .insert(key.to_owned(), value.to_owned());
        true
    }

    fn log(&self, level: Level, message: &str) {
        self.logs.borrow_mut().push((level, message.to_owned()));
    }
}
