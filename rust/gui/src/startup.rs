//! The one-block startup banner.
//!
//! Every run prints one line that answers "what is this build, which cursor
//! and style sources is it using, and can it find its own artwork?" It goes to
//! stderr and to the app log ring (the plugin log panel). `--quiet` or
//! `ROSM_QUIET_BANNER=1` suppresses it for scripted runs.
//!
//! The format is stable key=value text so a bug report can paste it as-is and
//! a test can assert the keys without timestamps. The map-cursor fields are
//! documented in [`crate::cursor::MapCursorSettings`].

use crate::cursor::{self, MapCursorMode, MapCursorSettings};
#[cfg(test)]
use crate::cursor::UnixBackend;
use crate::svg;

/// Icons the banner resolves to prove the artwork is reachable: both cursor
/// bases and one ordinary MapCSS icon.
pub const SELF_TEST_ICONS: [&str; 3] = [
    "cursor/normal.svg",
    "cursor/crosshair.svg",
    "presets/misc/contact.svg",
];

/// Whether the banner should print: not `--quiet`, and not
/// `ROSM_QUIET_BANNER=1`.
pub fn enabled(quiet_flag: bool, lookup: impl Fn(&str) -> Option<String>) -> bool {
    !quiet_flag && lookup("ROSM_QUIET_BANNER").as_deref() != Some("1")
}

/// The banner line, without a trailing newline.
pub fn banner(settings: MapCursorSettings, cursor_debug: bool) -> String {
    let mode = settings.mode();
    let xwayland = settings.xwayland;
    let external = svg::external_root()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "none".to_owned());
    let self_test: Vec<String> = SELF_TEST_ICONS
        .iter()
        .map(|name| match svg::describe(name) {
            // Resolution only: the SVG parse stays lazy until an icon is used.
            Ok(_) => format!("{name}=ok"),
            Err(tried) => format!("{name}=MISSING ({tried})"),
        })
        .collect();
    format!(
        "rosm-gui {} · debug: cursor={} map-cursor={} (source={}) session={} backend={} xwayland={} fallback={} cursor-debug={} · assets: embedded={} external={} · self-test: {}",
        crate::build_info::VERSION,
        if mode == MapCursorMode::Custom {
            "on"
        } else {
            "off"
        },
        mode.key(),
        settings.source().label(),
        cursor::session_type(),
        settings.backend.key(),
        if xwayland { "yes" } else { "no" },
        // The default that applies when nothing else chose: Custom everywhere;
        // the paint gating keeps the pointer visible if the sprite cannot paint.
        "custom",
        if cursor_debug { "on" } else { "off" },
        svg::EMBEDDED_IMAGE_COUNT,
        external,
        self_test.join(" "),
    )
}

/// Prints the banner to stderr and keeps it in the app log ring.
pub fn announce(app: &mut crate::app::RosmApp, settings: MapCursorSettings, cursor_debug: bool) {
    let line = banner(settings, cursor_debug);
    eprintln!("{line}");
    app.log_line("info", &line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_banner_has_every_documented_key_on_one_line() {
        let line = banner(
            MapCursorSettings {
                preference: Some(MapCursorMode::System),
                env_override: Some(MapCursorMode::Custom),
                ..MapCursorSettings::default()
            },
            true,
        );
        assert!(!line.contains('\n'), "{line}");
        assert!(
            line.starts_with(&format!(
                "rosm-gui {} · debug: cursor=on map-cursor=custom (source=env:ROSM_MAP_CURSOR)",
                crate::build_info::VERSION
            )),
            "{line}"
        );
        assert!(line.contains("session="), "{line}");
        assert!(line.contains("backend=- xwayland=no fallback=custom"), "{line}");
        assert!(line.contains("cursor-debug=on"), "{line}");
        assert!(
            line.contains(&format!("assets: embedded={}", svg::EMBEDDED_IMAGE_COUNT)),
            "{line}"
        );
        assert!(line.contains("external="), "{line}");
        for icon in SELF_TEST_ICONS {
            assert!(line.contains(&format!("{icon}=")), "{line}");
        }
    }

    #[test]
    fn the_banner_reports_the_custom_default_under_xwayland() {
        let line = banner(
            MapCursorSettings {
                xwayland: true,
                backend: UnixBackend::X11,
                ..MapCursorSettings::default()
            },
            false,
        );
        assert!(
            line.contains("map-cursor=custom (source=default)"),
            "{line}"
        );
        assert!(line.contains("backend=x11 xwayland=yes fallback=custom"), "{line}");
        assert!(line.contains("cursor=on"), "{line}");
        assert!(line.contains("cursor-debug=off"), "{line}");
    }

    #[test]
    fn the_banner_names_the_winit_backend() {
        let native = banner(
            MapCursorSettings {
                backend: UnixBackend::Wayland,
                ..MapCursorSettings::default()
            },
            false,
        );
        assert!(native.contains("backend=wayland xwayland=no"), "{native}");
        let x11 = banner(
            MapCursorSettings {
                backend: UnixBackend::X11,
                ..MapCursorSettings::default()
            },
            false,
        );
        assert!(x11.contains("backend=x11 xwayland=no"), "{x11}");
    }

    #[test]
    fn quiet_suppresses_the_banner() {
        assert!(enabled(false, |_| None));
        assert!(!enabled(true, |_| None));
        assert!(!enabled(false, |name| {
            (name == "ROSM_QUIET_BANNER").then(|| "1".to_owned())
        }));
        // Any other value keeps it.
        assert!(enabled(false, |name| {
            (name == "ROSM_QUIET_BANNER").then(|| "0".to_owned())
        }));
    }

    #[test]
    fn announcing_keeps_the_banner_in_the_app_log_ring() {
        let mut app = crate::app::RosmApp::new(crate::osm::DataSet::default());
        announce(&mut app, MapCursorSettings::default(), false);
        let log = app.plugin_log.borrow();
        let line = log.last().expect("the banner was logged");
        assert_eq!(line.plugin_id, "rosm-gui");
        assert_eq!(line.level, "info");
        assert!(
            line.message.starts_with(&format!(
                "rosm-gui {} · debug:",
                crate::build_info::VERSION
            )),
            "{line:?}"
        );
    }
}
