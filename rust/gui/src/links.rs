//! Browser hand-offs for JOSM's View → Advanced info (web) and History (web),
//! plus the `osm.org` links used by Copy server URLs.
//!
//! JOSM opens the system browser through `OpenBrowser`; ROSM does the same
//! with the platform's usual launcher (`xdg-open`, `open` or `cmd /c start`).
//! The URL builders are pure so they are unit-tested without a browser.

use std::process::Command;

use crate::osm::PrimitiveRef;

/// The default OSM website.
pub const DEFAULT_BROWSE_URL: &str = "https://www.openstreetmap.org";

/// The browse base URL; `ROSM_OSM_BROWSE_URL` points it at a mirror or a test
/// server.
pub fn base_browse_url() -> String {
    std::env::var("ROSM_OSM_BROWSE_URL")
        .ok()
        .map(|url| url.trim_end_matches('/').to_owned())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| DEFAULT_BROWSE_URL.to_owned())
}

/// The osm.org browse page of one saved primitive.
pub fn browse_url(primitive: PrimitiveRef) -> Option<String> {
    (primitive.id() > 0).then(|| {
        format!(
            "{}/{}/{}",
            base_browse_url(),
            primitive.kind(),
            primitive.id()
        )
    })
}

/// The osm.org history page of one saved primitive.
pub fn history_url(primitive: PrimitiveRef) -> Option<String> {
    browse_url(primitive).map(|url| format!("{url}/history"))
}

/// The osm.org note page.
pub fn note_url(id: i64) -> Option<String> {
    (id > 0).then(|| format!("{}/note/{id}", base_browse_url()))
}

/// The osm.org page of one changeset.
pub fn changeset_url(id: i64) -> Option<String> {
    (id > 0).then(|| format!("{}/changeset/{id}", base_browse_url()))
}

/// The osm.org map view at `lat`/`lon` and an integer zoom level.
pub fn location_url(lat: f64, lon: f64, zoom: f64) -> String {
    let zoom = zoom.round().clamp(0.0, 19.0) as i32;
    format!(
        "{}/#map={zoom}/{lat:.5}/{lon:.5}",
        base_browse_url()
    )
}

/// The launcher command for `url` on this platform.
pub fn browser_command(url: &str) -> (String, Vec<String>) {
    #[cfg(target_os = "macos")]
    {
        ("open".to_owned(), vec![url.to_owned()])
    }
    #[cfg(target_os = "windows")]
    {
        (
            "cmd".to_owned(),
            vec![
                "/C".to_owned(),
                "start".to_owned(),
                String::new(),
                url.to_owned(),
            ],
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ("xdg-open".to_owned(), vec![url.to_owned()])
    }
}

/// Opens `url` in the user's browser without waiting for it.
pub fn open_url(url: &str) -> Result<(), String> {
    let (program, args) = browser_command(url);
    Command::new(&program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not open the browser with {program}: {error}"))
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
        let (program, args) = browser_command("https://example.test/x");
        assert_eq!(args.last().unwrap(), "https://example.test/x");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        assert_eq!(program, "xdg-open");
        #[cfg(target_os = "macos")]
        assert_eq!(program, "open");
        #[cfg(target_os = "windows")]
        assert_eq!(program, "cmd");
    }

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
