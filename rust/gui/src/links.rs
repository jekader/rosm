//! Browser hand-offs for JOSM's View → Advanced info (web) and History (web),
//! plus the `osm.org` links used by Copy server URLs.
//!
//! JOSM opens the system browser through `OpenBrowser`; ROSM does the same
//! with the platform's usual launcher (`xdg-open`, `open` or `cmd /c start`).
//! The URL builders are pure so they are unit-tested without a browser.

use std::process::Command;

use crate::osm::PrimitiveRef;

/// The browse page of one saved primitive on `base`.
pub fn browse_url_at(base: &str, primitive: PrimitiveRef) -> Option<String> {
    let base = base.trim_end_matches('/');
    (primitive.id() > 0).then(|| {
        format!("{base}/{}/{}", primitive.kind(), primitive.id())
    })
}

/// The history page of one saved primitive on `base`.
pub fn history_url_at(base: &str, primitive: PrimitiveRef) -> Option<String> {
    browse_url_at(base, primitive).map(|url| format!("{url}/history"))
}

/// The note page on `base`.
pub fn note_url_at(base: &str, id: i64) -> Option<String> {
    let base = base.trim_end_matches('/');
    (id > 0).then(|| format!("{base}/note/{id}"))
}

/// The changeset page on `base`.
pub fn changeset_url_at(base: &str, id: i64) -> Option<String> {
    let base = base.trim_end_matches('/');
    (id > 0).then(|| format!("{base}/changeset/{id}"))
}

/// The map view on `base` at `lat`/`lon` and an integer zoom level.
pub fn location_url_at(base: &str, lat: f64, lon: f64, zoom: f64) -> String {
    let zoom = zoom.round().clamp(0.0, 19.0) as i32;
    format!(
        "{}/#map={zoom}/{lat:.5}/{lon:.5}",
        base.trim_end_matches('/')
    )
}


/// One browser launcher: a program and its arguments (the URL last).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launcher {
    pub program: String,
    pub args: Vec<String>,
}

impl Launcher {
    fn new(program: impl Into<String>, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().collect(),
        }
    }

    /// `program arg arg ...`, for the tests that pin the launcher order.
    #[cfg(test)]
    pub fn command_line(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// The launchers to try for `url`, in order, on this platform.
///
/// On Linux/BSD `$BROWSER` wins (it may hold a colon-separated list, each entry
/// a command with arguments), then the desktop conventions: `xdg-open`, `gio
/// open`, `sensible-browser` and `x-www-browser`. An environment where none of
/// them exists is normal (a minimal container, a broken desktop); the caller
/// reports the whole list instead of only the first `ENOENT`.
pub fn browser_launchers(url: &str, browser_env: Option<&str>) -> Vec<Launcher> {
    #[cfg(target_os = "macos")]
    {
        let _ = browser_env;
        vec![Launcher::new("open", [url.to_owned()])]
    }
    #[cfg(target_os = "windows")]
    {
        let _ = browser_env;
        vec![Launcher::new(
            "cmd",
            [
                "/C".to_owned(),
                "start".to_owned(),
                String::new(),
                url.to_owned(),
            ],
        )]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let mut launchers = Vec::new();
        // The desktop convention: BROWSER is a colon-separated preference
        // list and each entry may carry arguments ("firefox --new-window").
        for entry in browser_env.unwrap_or_default().split(':') {
            let mut words = entry.split_whitespace();
            let Some(program) = words.next() else {
                continue;
            };
            launchers.push(Launcher::new(
                program,
                words.map(str::to_owned).chain([url.to_owned()]),
            ));
        }
        for (program, prefix) in [
            ("xdg-open", &[][..]),
            ("gio", &["open"][..]),
            ("sensible-browser", &[][..]),
            ("x-www-browser", &[][..]),
        ] {
            launchers.push(Launcher::new(
                program,
                prefix
                    .iter()
                    .map(|arg| (*arg).to_owned())
                    .chain([url.to_owned()]),
            ));
        }
        launchers
    }
}

/// Opens `url` in the user's browser without waiting for it.
pub fn open_url(url: &str) -> Result<(), String> {
    let browser = std::env::var("BROWSER").ok();
    open_url_with(url, browser.as_deref(), |launcher| {
        Command::new(&launcher.program)
            .args(&launcher.args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
    })
}

/// [`open_url`] with an injected environment and spawner, so the fallback and
/// error behavior are testable without starting a browser.
pub fn open_url_with(
    url: &str,
    browser_env: Option<&str>,
    mut spawn: impl FnMut(&Launcher) -> std::io::Result<()>,
) -> Result<(), String> {
    let launchers = browser_launchers(url, browser_env);
    let mut errors = Vec::new();
    for launcher in &launchers {
        match spawn(launcher) {
            Ok(()) => return Ok(()),
            Err(error) => errors.push(format!("{} ({error})", launcher.program)),
        }
    }
    Err(format!(
        "Could not open a browser: none of {} could be started",
        errors.join(", ")
    ))
}

/// Removes and returns the URLs egui asked the integration to open this frame.
///
/// egui widgets (`hyperlink_to`, `Link`, Markdown links) queue
/// [`egui::OutputCommand::OpenUrl`] instead of launching anything themselves;
/// eframe's native backend does not consume those, so the app drains them and
/// hands them to [`open_url`].
pub fn take_open_urls(ctx: &egui::Context) -> Vec<String> {
    ctx.output_mut(|output| {
        let mut urls = Vec::new();
        output.commands.retain(|command| match command {
            egui::OutputCommand::OpenUrl(open) => {
                urls.push(open.url.clone());
                false
            }
            _ => true,
        });
        urls
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_BROWSE_URL: &str = "https://www.openstreetmap.org";
    fn browse_url(primitive: PrimitiveRef) -> Option<String> {
        browse_url_at(DEFAULT_BROWSE_URL, primitive)
    }
    fn history_url(primitive: PrimitiveRef) -> Option<String> {
        history_url_at(DEFAULT_BROWSE_URL, primitive)
    }
    fn note_url(id: i64) -> Option<String> {
        note_url_at(DEFAULT_BROWSE_URL, id)
    }
    fn changeset_url(id: i64) -> Option<String> {
        changeset_url_at(DEFAULT_BROWSE_URL, id)
    }
    fn location_url(lat: f64, lon: f64, zoom: f64) -> String {
        location_url_at(DEFAULT_BROWSE_URL, lat, lon, zoom)
    }

    #[test]
    fn browse_and_history_urls_name_the_primitive() {
        let node = PrimitiveRef::Node(123);
        let way = PrimitiveRef::Way(456);
        let relation = PrimitiveRef::Relation(789);
        assert!(browse_url(node).unwrap().ends_with("/node/123"));
        assert!(browse_url(way).unwrap().ends_with("/way/456"));
        assert!(browse_url(relation).unwrap().ends_with("/relation/789"));
        assert!(history_url(way).unwrap().ends_with("/way/456/history"));
        assert!(note_url(42).unwrap().ends_with("/note/42"));
    }

    #[test]
    fn links_follow_the_selected_server_website() {
        let base = rosm_core::api::website_for_api_url(
            rosm_core::api::OSM_API_DEV_MASTER,
        );
        assert_eq!(base, "https://master.apis.dev.openstreetmap.org");
        assert_eq!(
            browse_url_at(&base, PrimitiveRef::Node(7)).unwrap(),
            "https://master.apis.dev.openstreetmap.org/node/7"
        );
        assert_eq!(
            history_url_at(&base, PrimitiveRef::Way(8)).unwrap(),
            "https://master.apis.dev.openstreetmap.org/way/8/history"
        );
        assert_eq!(
            note_url_at(&base, 9).unwrap(),
            "https://master.apis.dev.openstreetmap.org/note/9"
        );
        assert_eq!(
            changeset_url_at(&base, 10).unwrap(),
            "https://master.apis.dev.openstreetmap.org/changeset/10"
        );
        assert!(location_url_at(&base, 52.0, 8.0, 15.0)
            .starts_with("https://master.apis.dev.openstreetmap.org/#map=15/"));
    }

    #[test]
    fn new_objects_have_no_web_page() {
        assert_eq!(browse_url(PrimitiveRef::Node(-1)), None);
        assert_eq!(history_url(PrimitiveRef::Way(0)), None);
        assert_eq!(note_url(0), None);
        assert_eq!(changeset_url(0), None);
    }

    #[test]
    fn changeset_urls_open_the_osm_changeset_page() {
        assert!(
            changeset_url(1234567)
                .unwrap()
                .ends_with("/changeset/1234567")
        );
        assert_eq!(changeset_url(-3), None);
    }

    #[test]
    fn location_url_uses_the_osm_map_fragment() {
        let url = location_url(52.9008, 8.4056, 15.4);
        assert!(url.ends_with("#map=15/52.90080/8.40560"), "{url}");
        let url = location_url(52.0, 8.0, -4.0);
        assert!(url.ends_with("#map=0/52.00000/8.00000"), "{url}");
        let url = location_url(52.0, 8.0, 99.0);
        assert!(url.ends_with("#map=19/52.00000/8.00000"), "{url}");
    }

    #[test]
    fn the_launcher_is_the_platform_default() {
        let launchers = browser_launchers("https://example.test/x", None);
        let first = launchers.first().unwrap();
        assert_eq!(first.args.last().unwrap(), "https://example.test/x");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            assert_eq!(first.program, "xdg-open");
            // The desktop conventions follow the direct launcher.
            let programs: Vec<&str> =
                launchers.iter().map(|launcher| launcher.program.as_str()).collect();
            assert_eq!(
                programs,
                ["xdg-open", "gio", "sensible-browser", "x-www-browser"]
            );
            let gio = &launchers[1];
            assert_eq!(gio.args, ["open", "https://example.test/x"]);
        }
        #[cfg(target_os = "macos")]
        assert_eq!(first.program, "open");
        #[cfg(target_os = "windows")]
        assert_eq!(first.program, "cmd");
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[test]
    fn the_browser_environment_is_tried_first_with_its_arguments() {
        let launchers = browser_launchers(
            "https://example.test/x",
            Some("firefox --new-window"),
        );
        assert_eq!(
            launchers[0],
            Launcher {
                program: "firefox".to_owned(),
                args: vec![
                    "--new-window".to_owned(),
                    "https://example.test/x".to_owned()
                ],
            }
        );
        // A colon-separated list is a preference list, as in the convention.
        let launchers = browser_launchers("https://example.test/x", Some("a:b --flag::"));
        let commands: Vec<String> = launchers[..3]
            .iter()
            .map(Launcher::command_line)
            .collect();
        assert_eq!(
            commands,
            [
                "a https://example.test/x",
                "b --flag https://example.test/x",
                "xdg-open https://example.test/x",
            ]
        );
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[test]
    fn the_first_launcher_that_starts_wins() {
        let mut tried = Vec::new();
        let result = open_url_with("https://example.test/x", None, |launcher| {
            tried.push(launcher.program.clone());
            if launcher.program == "xdg-open" {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Ok(()));
        assert_eq!(tried, ["xdg-open", "gio"], "it stops at the first success");
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[test]
    fn a_missing_launcher_is_reported_for_the_whole_list() {
        let error = open_url_with("https://example.test/x", Some("broken"), |launcher| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} not found", launcher.program),
            ))
        })
        .unwrap_err();
        assert!(error.contains("broken"), "{error}");
        assert!(error.contains("xdg-open"), "{error}");
        assert!(error.contains("gio"), "{error}");
        assert!(error.contains("could be started"), "{error}");    }

    #[test]
    fn url_commands_are_drained_and_other_commands_kept() {
        let ctx = egui::Context::default();
        ctx.send_cmd(egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab(
            "https://example.test/a",
        )));
        ctx.send_cmd(egui::OutputCommand::CopyText("copied".to_owned()));
        assert_eq!(take_open_urls(&ctx), vec!["https://example.test/a".to_owned()]);
        assert!(take_open_urls(&ctx).is_empty(), "a drained command is gone");
        assert_eq!(
            ctx.output(|output| output.commands.clone()),
            vec![egui::OutputCommand::CopyText("copied".to_owned())],
            "commands the app does not handle stay for the integration"
        );
    }
}
