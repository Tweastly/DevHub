//! The panel's HTML: shared shell (sidebar, top bar, mobile navigation), components
//! and helpers. Each page lives in its own submodule. Styles and behaviour are in
//! assets/app.css and assets/app.js, served with long-lived caching.

pub mod access;
pub mod address;
pub mod audit;
pub mod auth;
pub mod claude;
pub mod containers;
pub mod ctxmenu;
pub mod files;
pub mod images;
pub mod network;
pub mod overview;
pub mod profiles;
pub mod project;
pub mod projects;
pub mod resources;
pub mod security;
pub mod setup;
pub mod stack;
pub mod stack_add;
pub mod stacks;
pub mod update;
pub mod volmap;
pub mod volumes;

use crate::db::{self, Project};
use crate::docker::Status;
use crate::host::Host;
use crate::timefmt;
use crate::updater::Info as UpdateInfo;
use crate::{auth as session, AppState};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use maud::{html, Markup, PreEscaped, DOCTYPE};
use std::collections::HashMap;

// ---------- Static assets ----------

const CSS: &str = include_str!("../../assets/app.css");
const JS: &str = include_str!("../../assets/app.js");

/// Short content hash for cache-busting the asset URLs.
fn asset_version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in CSS
            .bytes()
            .chain(JS.bytes())
            .chain(crate::i18n::SOURCE.bytes())
        {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        format!("{:x}", h & 0xffffffff)
    })
}

pub async fn asset(
    axum::extract::Path(file): axum::extract::Path<String>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let (body, ty) = match file.as_str() {
        "app.css" => (CSS, "text/css; charset=utf-8"),
        "app.js" if q.get("lang").is_some_and(|l| l == "en") => {
            (crate::i18n::script_en(JS), "text/javascript; charset=utf-8")
        }
        "app.js" => (JS, "text/javascript; charset=utf-8"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, ty),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        body,
    )
        .into_response()
}

/// Fonts served by DevHub itself (SIL OFL 1.1, licences in assets/fonts): nothing loaded
/// from Google. Pages shown on a project's host load them from the dashboard, hence CORS.
pub async fn font(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let body: &'static [u8] = match file.as_str() {
        "instrument-sans-latin.woff2" => {
            include_bytes!("../../assets/fonts/instrument-sans-latin.woff2")
        }
        "instrument-sans-latin-ext.woff2" => {
            include_bytes!("../../assets/fonts/instrument-sans-latin-ext.woff2")
        }
        "jetbrains-mono-latin.woff2" => {
            include_bytes!("../../assets/fonts/jetbrains-mono-latin.woff2")
        }
        "jetbrains-mono-latin-ext.woff2" => {
            include_bytes!("../../assets/fonts/jetbrains-mono-latin-ext.woff2")
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let headers = [
        (header::CONTENT_TYPE, "font/woff2"),
        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
    ];
    (headers, body).into_response()
}

/// The web terminal (xterm.js 5.5.0 and its fit addon, MIT, assets/xterm), served by DevHub
/// rather than a CDN: no outside script on the page that opens a shell.
pub async fn xterm(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let (body, ty) = match file.as_str() {
        "xterm.js" => (
            include_str!("../../assets/xterm/xterm.js"),
            "text/javascript; charset=utf-8",
        ),
        "addon-fit.js" => (
            include_str!("../../assets/xterm/addon-fit.js"),
            "text/javascript; charset=utf-8",
        ),
        "xterm.css" => (
            include_str!("../../assets/xterm/xterm.css"),
            "text/css; charset=utf-8",
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, ty),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        body,
    )
        .into_response()
}

/// The terminal page's styles and scripts.
pub fn xterm_assets() -> Markup {
    html! {
        link rel="stylesheet" href="/assets/xterm/xterm.css?v=5.5.0";
        script src="/assets/xterm/xterm.js?v=5.5.0" {}
        script src="/assets/xterm/addon-fit.js?v=0.10.0" {}
    }
}

const FAVICON: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Cpath d='M10.1 2h3.8l5.6 16H4.5z' fill='%23e0712f'/%3E%3Cpath d='M8.3 8h7.4l.8 2.3H7.5zM6.6 13h10.8l.8 2.3H5.8z' fill='%23fff'/%3E%3Crect x='2.5' y='18' width='19' height='3.2' rx='1.2' fill='%23b4541f'/%3E%3C/svg%3E";

pub fn head(title: &str) -> Markup {
    head_at(title, "")
}

/// `origin` prefixes the asset URLs. Pages served on a project's host (private page,
/// proxy errors) must load them from the dashboard: a relative /assets/… would be
/// forwarded to the project itself.
pub fn head_at(title: &str, origin: &str) -> Markup {
    let v = asset_version();
    html! {
        meta charset="utf-8";
        meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover";
        meta name="color-scheme" content="light dark";
        title { (title) }
        // DevHub's icon on its own pages only. On a project's host (private page, proxy errors,
        // shown while the project starts) an empty one: the browser keeps the icon a page URL
        // had, and the project's site, often without one, then wore DevHub's.
        @if origin.is_empty() { link rel="icon" href=(FAVICON); } @else { link rel="icon" href="data:,"; }
        link rel="stylesheet" href={(origin) "/assets/app.css?v=" (v)};
        script src={(origin) "/assets/app.js?v=" (v) @if crate::i18n::en() { "&lang=en" }} defer {}
        // Prefetch panel links on hover. Safe: every action is a POST form.
        script type="speculationrules" { (PreEscaped(r#"{"prefetch":[{"source":"document","where":{"and":[{"href_matches":"/*"},{"not":{"href_matches":"/*/terminal"}},{"not":{"href_matches":"/*download*"}}]},"eagerness":"moderate"}]}"#)) }
    }
}

/// `data-theme` from the "theme" cookie; absent = follow the device.
pub fn theme(jar: &CookieJar) -> Option<&'static str> {
    match jar.get("theme").map(|c| c.value()) {
        Some("dark") => Some("dark"),
        Some("light") => Some("light"),
        _ => None,
    }
}

// ---------- Icons (Lucide-style strokes) ----------

/// DevHub's own code, free (AGPL-3.0): a discreet link in the profile menu and in /menu.
pub const SOURCE_URL: &str = "https://github.com/Tweastly/DevHub";
const STAR_HINT: &str =
    "DevHub est libre et open source (AGPL-3.0). Une étoile sur GitHub aide à le faire connaître.";

pub fn icon(name: &str) -> Markup {
    icon_c(name, "")
}

/// An icon: a reference to its symbol in the page's sprite (`icons_layer` adds the symbols
/// the page uses). A card's menu holds some thirty icons: drawn each time, they made most
/// of a page's weight. Their strokes come from app.css (`svg.i`).
pub fn icon_c(name: &str, class: &str) -> Markup {
    let key = if icon_paths(name).is_some() {
        name
    } else {
        "_"
    };
    let cls = if class.is_empty() {
        "i".to_string()
    } else {
        format!("i {class}")
    };
    html! {
        svg.(cls) viewBox="0 0 24 24" width="16" height="16" aria-hidden="true" { use href={"#i-" (key)} {} }
    }
}

/// The strokes of an icon, by name (`_`: the fallback, for a name it doesn't know).
fn icon_paths(name: &str) -> Option<&'static str> {
    Some(match name {
        "grid" => {
            r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>"#
        }
        "box" => r#"<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="m3 8 9 5 9-5M12 13v8"/>"#,
        "sparkles" => {
            r#"<path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z"/><path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8z"/>"#
        }
        "github" => {
            r#"<path fill="currentColor" stroke="none" d="M12 2a10 10 0 0 0-3.2 19.5c.5.1.7-.2.7-.5v-1.7c-2.8.6-3.4-1.3-3.4-1.3-.5-1.2-1.1-1.5-1.1-1.5-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.3 1.1 2.9.8.1-.6.3-1.1.6-1.3-2.2-.3-4.6-1.1-4.6-5a3.9 3.9 0 0 1 1-2.7c-.1-.2-.4-1.3.1-2.7 0 0 .8-.3 2.8 1a9.6 9.6 0 0 1 5 0c2-1.3 2.8-1 2.8-1 .5 1.4.2 2.5.1 2.7a3.9 3.9 0 0 1 1 2.7c0 3.9-2.4 4.7-4.6 5 .4.3.7.9.7 1.8V21c0 .3.2.6.7.5A10 10 0 0 0 12 2z"/>"#
        }
        "key" => {
            r#"<circle cx="7.5" cy="15.5" r="4.5"/><path d="m10.7 12.3 9.8-9.8M17 6l3 3M14.5 8.5l2 2"/>"#
        }
        "list" => r#"<path d="M8 6h13M8 12h13M8 18h13M3.5 6h.01M3.5 12h.01M3.5 18h.01"/>"#,
        "refresh" => r#"<path d="M21 12a9 9 0 1 1-3-6.7L21 8"/><path d="M21 3v5h-5"/>"#,
        "search" => r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>"#,
        "layers" => r#"<path d="m12 3 9 5-9 5-9-5z"/><path d="m3 13 9 5 9-5"/>"#,
        "x" => r#"<path d="M6 6l12 12M18 6 6 18"/>"#,
        "plus" => r#"<path d="M12 5v14M5 12h14"/>"#,
        "play" => r#"<path d="M7 4.5v15l12-7.5z"/>"#,
        "stop" => r#"<rect x="6" y="6" width="12" height="12" rx="2"/>"#,
        "restart" => r#"<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/>"#,
        "sparkles2" => {
            r#"<path fill="currentColor" stroke="none" d="M10 3.5c.4 3.2 1.4 5.2 3 6.4 1.4 1 3.1 1.4 5 1.6-1.9.2-3.6.6-5 1.6-1.6 1.2-2.6 3.2-3 6.4-.4-3.2-1.4-5.2-3-6.4-1.4-1-3.1-1.4-5-1.6 1.9-.2 3.6-.6 5-1.6 1.6-1.2 2.6-3.2 3-6.4z"/><path fill="currentColor" stroke="none" d="M18.5 2c.2 1.5.7 2.4 1.4 3 .6.4 1.4.7 2.3.8-.9.1-1.7.4-2.3.8-.7.6-1.2 1.5-1.4 3-.2-1.5-.7-2.4-1.4-3-.6-.4-1.4-.7-2.3-.8.9-.1 1.7-.4 2.3-.8.7-.6 1.2-1.5 1.4-3z"/>"#
        }
        "rebuild" => {
            r#"<path d="M3.5 12a8.5 8.5 0 0 1 14.5-6L21 9"/><path d="M21 4v5h-5"/><path d="M20.5 12A8.5 8.5 0 0 1 6 18l-3-3"/><path d="M3 20v-5h5"/>"#
        }
        "wrench" => {
            r#"<path d="M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.6 2.6-2.4-.6-.6-2.4z"/>"#
        }
        "external" => {
            r#"<path d="M14 4h6v6M20 4l-9 9"/><path d="M19 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h5"/>"#
        }
        "cloud" => {
            r#"<path d="M7 18.5a4.5 4.5 0 0 1-.7-8.95 6 6 0 0 1 11.5 1.2A3.9 3.9 0 0 1 17.5 18.5z"/>"#
        }
        "globe" => {
            r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>"#
        }
        "folder" => {
            r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#
        }
        "file" => {
            r#"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>"#
        }
        "image" => {
            r#"<rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-5-5L5 21"/>"#
        }
        "network" => {
            r#"<rect x="9" y="2.5" width="6" height="5" rx="1"/><rect x="2.5" y="16.5" width="6" height="5" rx="1"/><rect x="15.5" y="16.5" width="6" height="5" rx="1"/><path d="M12 7.5V12M5.5 16.5V12h13v4.5"/>"#
        }
        "plug" => {
            r#"<path d="M9 2v5M15 2v5"/><path d="M6 7h12v4a6 6 0 0 1-12 0z"/><path d="M12 17v5"/>"#
        }
        "link" => {
            r#"<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>"#
        }
        "terminal" => r#"<path d="m5 7 5 5-5 5M12 17h7"/>"#,
        "sliders" => {
            r#"<path d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0"/><circle cx="16" cy="6" r="2"/><circle cx="10" cy="12" r="2"/><circle cx="18" cy="18" r="2"/>"#
        }
        "copy" => {
            r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>"#
        }
        "download" => r#"<path d="M12 4v11M7 10l5 5 5-5M5 20h14"/>"#,
        "upload" => r#"<path d="M12 20V9M7 14l5-5 5 5M5 4h14"/>"#,
        "trash" => r#"<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13"/>"#,
        "pencil" => r#"<path d="M4 20h4L19 9l-4-4L4 16z"/>"#,
        "clock" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#,
        "lock" => {
            r#"<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>"#
        }
        "eye" => {
            r#"<path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>"#
        }
        "eye-off" => {
            r#"<path d="M10.7 5.1A10 10 0 0 1 12 5c6.4 0 10 7 10 7a17 17 0 0 1-2.2 3.1M6.6 6.6C3.8 8.4 2 12 2 12s3.6 7 10 7a9.7 9.7 0 0 0 5.4-1.6"/><path d="M9.9 9.9a3 3 0 0 0 4.2 4.2M2 2l20 20"/>"#
        }
        "sun" => {
            r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>"#
        }
        "moon" => r#"<path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z"/>"#,
        "logout" => {
            r#"<path d="M14 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4M10 16l-4-4 4-4M6 12h10"/>"#
        }
        "server" => {
            r#"<rect x="3" y="4" width="18" height="7" rx="1.5"/><rect x="3" y="13" width="18" height="7" rx="1.5"/><path d="M7 7.5h.01M7 16.5h.01"/>"#
        }
        "arrow-up" => r#"<path d="M12 19V5M5 12l7-7 7 7"/>"#,
        "check" => r#"<path d="m5 12 5 5 9-10"/>"#,
        "check-circle" => r#"<circle cx="12" cy="12" r="9"/><path d="m8 12 3 3 5-6"/>"#,
        "alert" => r#"<path d="M12 3 2 20h20z"/><path d="M12 10v4M12 17h.01"/>"#,
        "info" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>"#,
        "error" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 8v5M12 16h.01"/>"#,
        "shield" => {
            r#"<path d="M12 3 4 6v6c0 4.5 3.4 8.4 8 9 4.6-.6 8-4.5 8-9V6z"/><path d="m9 12 2 2 4-4"/>"#
        }
        "laptop" => r#"<rect x="4" y="5" width="16" height="11" rx="1.5"/><path d="M2 19h20"/>"#,
        "phone" => r#"<rect x="7" y="2.5" width="10" height="19" rx="2"/><path d="M11 18h2"/>"#,
        "back" => r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-2"/>"#,
        "chevron-left" => r#"<path d="m15 18-6-6 6-6"/>"#,
        "chevron-right" => r#"<path d="m9 18 6-6-6-6"/>"#,
        "chevron-down" => r#"<path d="m6 9 6 6 6-6"/>"#,
        "arrow-right" => r#"<path d="M5 12h14M13 6l6 6-6 6"/>"#,
        "pin" => {
            r#"<path d="M12 3l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8L3.5 9.2l5.9-.9z"/>"#
        }
        "cpu" => {
            r#"<rect x="7" y="7" width="10" height="10" rx="1.5"/><path d="M9 3v3M15 3v3M9 18v3M15 18v3M3 9h3M3 15h3M18 9h3M18 15h3"/>"#
        }
        "memory" => {
            r#"<rect x="3" y="7" width="18" height="10" rx="1.5"/><path d="M7 11v2M11 11v2M15 11v2M7 17v2M17 17v2"/>"#
        }
        "database" => {
            r#"<ellipse cx="12" cy="5.5" rx="7.5" ry="2.8"/><path d="M4.5 5.5v13c0 1.5 3.4 2.8 7.5 2.8s7.5-1.3 7.5-2.8v-13"/><path d="M4.5 12c0 1.5 3.4 2.8 7.5 2.8s7.5-1.3 7.5-2.8"/>"#
        }
        "disk" => {
            r#"<path d="M4 15 6.5 5h11L20 15"/><rect x="4" y="15" width="16" height="5" rx="1.5"/><path d="M8 17.5h.01"/>"#
        }
        "git" => {
            r#"<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="8" r="2"/><path d="M6 7v10M18 10c0 4-6 3-11 8"/>"#
        }
        "dots" => {
            r#"<circle cx="5" cy="12" r="1.2"/><circle cx="12" cy="12" r="1.2"/><circle cx="19" cy="12" r="1.2"/>"#
        }
        "home" => r#"<path d="M3 11 12 4l9 7"/><path d="M5 10v10h14V10"/>"#,
        "browser" => {
            r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M7 6.5h.01M10 6.5h.01"/>"#
        }
        "hexagon" => r#"<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/>"#,
        "nodejs" => {
            r#"<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M10 9v5a1.5 1.5 0 0 1-3 0M17 10c-1-1.5-4-1.2-4 .5 0 2 4 1 4 3.2 0 1.7-3 2-4.2.3"/>"#
        }
        "rust" => {
            r#"<circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="2.5"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1 7 17M17 7l2.1-2.1"/>"#
        }
        "python" => {
            r#"<path d="M12 3c-4 0-4 1.8-4 3v2h4v1H6c-2 0-3 1.5-3 3.5S4 16 6 16h2v-2.5c0-1.4 1.2-2.5 2.6-2.5h3.8c1.4 0 2.6-1.1 2.6-2.5V6c0-1.6-1.6-3-5-3z"/><path d="M12 21c4 0 4-1.8 4-3v-2h-4v-1h6c2 0 3-1.5 3-3.5S20 8 18 8h-2v2.5c0 1.4-1.2 2.5-2.6 2.5H9.6C8.2 13 7 14.1 7 15.5V18c0 1.6 1.6 3 5 3z"/>"#
        }
        "go" => {
            r#"<path d="M2 10h5M3 13h4M14 8a4.5 4.5 0 1 0 0 9 4.5 4.5 0 0 0 0-9z"/><path d="M14 12.5h4.5"/>"#
        }
        "cube" => {
            r#"<path d="M12 2.5 20.5 7v10L12 21.5 3.5 17V7z"/><path d="M3.5 7 12 11.5 20.5 7M12 11.5v10"/><path d="M7.7 9.3v4.4M16.3 9.3v4.4" opacity=".6"/>"#
        }
        "players" => {
            r#"<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20a6.5 6.5 0 0 1 13 0"/><path d="M16 4.6a3.5 3.5 0 0 1 0 6.8M18 14a6 6 0 0 1 3.5 6"/>"#
        }
        "proxy" => {
            r#"<path d="M3 7h13"/><path d="m13 4 3 3-3 3"/><path d="M21 17H8"/><path d="m11 14-3 3 3 3"/>"#
        }
        "queue" => r#"<path d="M4 6h9M4 12h9M4 18h9"/><path d="m17 8 4 4-4 4"/>"#,
        "bucket" => {
            r#"<ellipse cx="12" cy="6" rx="8" ry="2.5"/><path d="M4 6l1.6 13.2a2 2 0 0 0 2 1.8h8.8a2 2 0 0 0 2-1.8L20 6"/>"#
        }
        "activity" => r#"<path d="M3 12h4l3-8 4 16 3-8h4"/>"#,
        "mail" => {
            r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m3.5 6.5 8.5 6 8.5-6"/>"#
        }
        "door" => {
            r#"<path d="M5 21V4.5A1.5 1.5 0 0 1 6.5 3h11A1.5 1.5 0 0 1 19 4.5V21M3 21h18"/><circle cx="15" cy="12.5" r="1"/>"#
        }
        "plus-hex" => r#"<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M12 9v6M9 12h6"/>"#,
        "_" => r#"<circle cx="12" cy="12" r="9"/>"#,
        _ => return None,
    })
}

/// The symbols of the icons `html` uses (`href="#i-<name>"`), as a hidden sprite; None when
/// it uses none.
pub fn icon_sprite(html: &str) -> Option<String> {
    const MARK: &str = "href=\"#i-";
    let mut names = std::collections::BTreeSet::new();
    let mut rest = html;
    while let Some(i) = rest.find(MARK) {
        rest = &rest[i + MARK.len()..];
        let end = rest.find('"').unwrap_or(rest.len());
        names.insert(&rest[..end]);
        rest = &rest[end..];
    }
    let symbols: Vec<String> = names
        .into_iter()
        .filter_map(|n| {
            Some(format!(
                r#"<symbol id="i-{n}" viewBox="0 0 24 24">{}</symbol>"#,
                icon_paths(n)?
            ))
        })
        .collect();
    if symbols.is_empty() {
        return None;
    }
    Some(format!(
        r#"<svg class="icons" style="display:none" aria-hidden="true" xmlns="http://www.w3.org/2000/svg">{}</svg>"#,
        symbols.concat()
    ))
}

/// `html` with the sprite of its icons: at the start of its body, or before a fragment
/// (what app.js fetches and puts in a page: it brings its own symbols).
pub fn with_icon_sprite(html: &str) -> Option<String> {
    let sprite = icon_sprite(html)?;
    let at = html
        .find("<body")
        .and_then(|b| html[b..].find('>').map(|e| b + e + 1))
        .unwrap_or(0);
    Some(format!("{}{}{}", &html[..at], sprite, &html[at..]))
}

/// Outermost layer: adds the sprite of its icons to each HTML page of DevHub (never to what
/// a project answers through the proxy).
pub async fn icons_layer(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let res = next.run(req).await;
    let html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/html"));
    if !html || res.extensions().get::<crate::i18n::Untouched>().is_some() {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 32 << 20).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "page too large").into_response();
    };
    let body = match std::str::from_utf8(&bytes).ok().and_then(with_icon_sprite) {
        Some(page) => axum::body::Body::from(page),
        None => axum::body::Body::from(bytes),
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, body)
}

/// The mark: a traffic cone (a building site), in the accent colour.
pub fn logo(size: u32) -> Markup {
    html! {
        svg.logo width=(size) height=(size) viewBox="0 0 24 24" aria-hidden="true" {
            (PreEscaped(CONE))
        }
    }
}

const CONE: &str = r##"<path d="M10.1 2h3.8l5.6 16H4.5z" fill="currentColor"/><path d="M8.3 8h7.4l.8 2.3H7.5zM6.6 13h10.8l.8 2.3H5.8z" fill="#fff"/><rect x="2.5" y="18" width="19" height="3.2" rx="1.2" fill="currentColor"/>"##;

// ---------- Formatting ----------

pub fn mb(bytes: u64) -> u64 {
    bytes / 1_048_576
}

pub fn gb(mb: i64) -> String {
    format!("{:.1}", mb as f64 / 1024.0)
}

pub fn size(b: u64) -> String {
    match b {
        b if b < 1024 => format!("{b} o"),
        b if b < 1024 * 1024 => format!("{:.1} Ko", b as f64 / 1024.0),
        b if b < 1024 * 1024 * 1024 => format!("{:.0} Mo", b as f64 / 1_048_576.0),
        b => format!("{:.0} Go", b as f64 / 1_073_741_824.0),
    }
}

pub fn pct(used: f64, max: f64) -> f64 {
    if max > 0.0 {
        (used / max * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(['-', '_', '.', ' '])
        .filter(|p| !p.is_empty())
        .collect();
    let s: String = if parts.len() > 1 {
        parts
            .iter()
            .take(2)
            .filter_map(|p| p.chars().next())
            .collect()
    } else {
        name.chars().take(2).collect()
    };
    s.to_uppercase()
}

/// A project's name, and its identifier after it when they differ (« Le Fournil le-fournil »).
pub fn name_and_id(label: &str, id: &str) -> Markup {
    html! {
        span { (label) }
        @if label != id { " " span.mono.dim { (id) } }
    }
}

/// A profile's picture, or its initials.
pub fn profile_avatar(p: &db::Profile, class: &str) -> Markup {
    html! {
        @if p.avatar_ver > 0 {
            img class={"avatar round " (class)} src={"/profiles/" (p.id) "/avatar?v=" (p.avatar_ver)} alt="" width="34" height="34";
        } @else {
            span class={"avatar round " (class)} { (initials(&p.name)) }
        }
    }
}

/// Docker state → label shown next to the dot (app.js keeps the same table for live updates).
pub fn state_label(state: &str) -> &str {
    match state {
        "running" => "En ligne",
        "exited" => "Arrêté",
        "restarting" => "Redémarre",
        "created" => "Créé",
        "paused" => "En pause",
        "dead" => "En échec",
        "absent" => "Construction",
        "failed" => "Échec",
        "missing" => "Pas de conteneur",
        s => s,
    }
}

/// State pill wired to the live stream. A project without container shows whether it is
/// building, failed or idle (see ops::shown_state).
pub fn state_pill(ctx: &Ctx, project: &str, state: &str) -> Markup {
    let state = crate::ops::shown_state(&ctx.st, project, state);
    html! { span class={"pill " (state)} data-live={(project) ":state"} { (state_label(&state)) } }
}

/// For a project without container: the build step (live), or the error.
pub fn build_note(ctx: &Ctx, project: &str) -> Markup {
    let state = crate::ops::shown_state(&ctx.st, project, "absent");
    let text = crate::ops::build_text(&ctx.st, project);
    html! {
        @match state.as_str() {
            "failed" => p.note.build-err { b { "La construction a échoué : " } span data-live={(project) ":build"} { (text.unwrap_or_default()) } },
            "missing" => p.note { "Aucun conteneur : la construction a été interrompue (redémarrage de DevHub ?). Relance-la." },
            _ => p.note { span data-live={(project) ":build"} { (text.unwrap_or_else(|| "Préparation".into())) } "…" },
        }
    }
}

/// One-line version for tables; the full text is in the tooltip and on the project page.
pub fn build_line(ctx: &Ctx, project: &str) -> Markup {
    let state = crate::ops::shown_state(&ctx.st, project, "absent");
    let text = crate::ops::build_text(&ctx.st, project).unwrap_or_default();
    html! {
        @match state.as_str() {
            "failed" => span.build-line.err title=(text) { "échec — " (text) },
            "missing" => span.build-line { "construction interrompue" },
            _ => span.build-line data-live={(project) ":build"} title=(text) { (text) },
        }
    }
}

/// Retry button for a failed or interrupted build; a disabled "Démarrer" while it builds.
pub fn build_button(ctx: &Ctx, project: &str, back: &str, class: &str) -> Markup {
    let state = crate::ops::shown_state(&ctx.st, project, "absent");
    html! {
        @if state == "absent" {
            button class={"btn disabled " (class)} disabled { "Démarrer" }
        } @else {
            form.inline method="post" action={"/projects/" (project) "/rebuild"} {
                input type="hidden" name="back" value=(back);
                button class={"btn primary " (class)} { (if state == "failed" { "Réessayer" } else { "Construire" }) }
            }
        }
    }
}

/// Gauge: neutral while normal, amber from 80 %, red from 92 % (app.js applies the same thresholds live).
pub fn bar(pct: f64, live: Option<String>, class: &str) -> Markup {
    let level = if pct >= 92.0 {
        " err"
    } else if pct >= 80.0 {
        " warn"
    } else {
        ""
    };
    let cls = format!("bar {class}{level}");
    html! { div class=(cls) { i style={"width:" (format!("{pct:.0}")) "%"} data-live=[live] {} } }
}

/// Time range of a history chart: 24 h = 24 × 1 h, 7 j = 28 × 6 h, 30 j = 30 days.
/// Buckets are aligned on whole hours / days and end with the current one.
pub struct Period {
    pub key: &'static str,
    pub since: i64,
    pub span: i64,
    pub buckets: i64,
}

impl Period {
    pub fn of(key: &str) -> Period {
        let (key, span, buckets) = match key {
            "7j" => ("7j", 6 * 3600, 28),
            "30j" => ("30j", 86400, 30),
            _ => ("24h", 3600, 24),
        };
        let end = (db::now() / span + 1) * span;
        Period {
            key,
            since: end - buckets * span,
            span,
            buckets,
        }
    }
}

/// Top of the vertical scale: the peak rounded up (5, 10, 25, 50, 100 %…).
fn nice_max(v: f64) -> f64 {
    [5.0, 10.0, 25.0, 50.0, 100.0, 200.0, 400.0, 800.0]
        .into_iter()
        .find(|s| v <= *s)
        .unwrap_or((v / 100.0).ceil() * 100.0)
}

/// CPU history as columns. Hovering or tapping one shows its time range and value
/// (app.js, in the viewer's local time; the axis labels here are UTC until then).
pub fn spark(values: &[Option<f64>], p: &Period) -> Markup {
    let peak = values.iter().flatten().cloned().fold(0.0, f64::max);
    let scale = nice_max(peak);
    let mid = p.since + p.buckets / 2 * p.span;
    html! {
        div.spark-w data-span=(p.span) {
            span.spark-max { (scale) " %" }
            div.spark {
                @for (i, v) in values.iter().enumerate() {
                    @let cls = match v { None => Some("none"), Some(v) if *v >= peak && peak > 0.0 => Some("hi"), _ => None };
                    i class=[cls] data-ts=(p.since + i as i64 * p.span) data-v=[v.map(|v| format!("{v:.1}"))] {
                        b style={"height:" (format!("{:.0}", v.map(|v| v / scale * 100.0).unwrap_or(0.0).max(8.0))) "%"} {}
                    }
                }
            }
            div.spark-axis {
                span data-ts=(p.since) { (timefmt::axis(p.since, p.span)) }
                span data-ts=(mid) { (timefmt::axis(mid, p.span)) }
                span { "maintenant" }
            }
            div.spark-tip role="status" hidden {}
        }
    }
}

pub fn actor(a: &str) -> Markup {
    let (cls, label) = match (a, db::ai_name(a)) {
        (_, Some(name)) => ("ai", name),
        ("?", _) => ("fail", "?"),
        ("owner", _) => ("owner", "owner"),
        _ => ("system", a),
    };
    html! { span class={"actor " (cls)} title=[db::ai_name(a).map(|_| "Assistant IA")] { @if cls == "ai" { (icon_c("sparkles2", "sm")) } (label) } }
}

pub fn alert(kind: &str, body: Markup) -> Markup {
    let ic = match kind {
        "ok" => "check-circle",
        "warn" => "alert",
        "err" => "error",
        _ => "info",
    };
    html! { div class={"alert " (kind)} { (icon(ic)) div { (body) } } }
}

/// Optional `?ok=` / `?err=` message after a form action.
pub fn flash(q: &HashMap<String, String>) -> Markup {
    html! {
        @if let Some(e) = q.get("err") { div.flash { (alert("err", html! { (e) })) } }
        @if let Some(m) = q.get("ok") { div.flash { (alert("ok", html! { (m) })) } }
    }
}

pub fn copy_btn(text: &str) -> Markup {
    html! { button.btn.sm type="button" data-copy=(text) { (icon("copy")) span.lbl { "Copier" } } }
}

// ---------- Audit entries → (project, action, detail) for display ----------

pub struct Event {
    pub project: Option<String>,
    pub label: String,
    pub detail: String,
}

pub fn event(names: &[String], action: &str, detail: &str) -> Event {
    if let Some((p, rest)) = action.split_once(':') {
        if names.iter().any(|n| n == p) {
            return Event {
                project: Some(p.into()),
                label: rest.into(),
                detail: detail.into(),
            };
        }
    }
    for n in names {
        if let Some(rest) = detail.strip_prefix(n.as_str()) {
            if rest.is_empty() || rest.starts_with([':', ' ', '(', '→', '✕', '←']) {
                let rest = rest.trim_start_matches([':', ' ']);
                return Event {
                    project: Some(n.clone()),
                    label: action.into(),
                    detail: rest.into(),
                };
            }
        }
    }
    Event {
        project: None,
        label: action.into(),
        detail: detail.into(),
    }
}

/// "Claude a lancé npm install dans mon-site" style sentence for the overview.
pub fn sentence(actor: &str, ev: &Event) -> Markup {
    // Built whole in each language: the dictionary can't reorder "a créé".
    let en = crate::i18n::en();
    let name = db::ai_name(actor);
    let who = match actor {
        _ if name.is_some() => {
            if en {
                name.unwrap_or_default().to_string()
            } else {
                format!("{} a", name.unwrap_or_default())
            }
        }
        "owner" => (if en { "You" } else { "Tu as" }).into(),
        "?" => (if en { "Someone" } else { "Quelqu'un a" }).into(),
        _ => (if en { "The system" } else { "Le système a" }).into(),
    };
    let (fr, english) = match ev.label.as_str() {
        "run_command" => ("lancé", "ran"),
        "file.save" | "write_file" | "edit_file" => ("modifié", "changed"),
        "project.create" => ("créé", "created"),
        "project.start" => ("démarré", "started"),
        "project.stop" => ("arrêté", "stopped"),
        "project.restart" => ("redémarré", "restarted"),
        "project.rebuild" => ("reconstruit", "rebuilt"),
        "project.resources" => ("changé les ressources de", "changed the resources of"),
        "container.start" => ("démarré le conteneur", "started the container"),
        "container.stop" => ("arrêté le conteneur", "stopped the container"),
        "container.restart" => ("redémarré le conteneur", "restarted the container"),
        "login.ok" => ("ouvert une session", "signed in"),
        "devhub.rollback" => (
            "remis l'ancienne version de DevHub après une mise à jour qui ne répondait pas",
            "put back DevHub's previous version after an update that didn't answer",
        ),
        _ => ("fait", "did"),
    };
    let verb = if en { english } else { fr };
    let detail_first = matches!(
        ev.label.as_str(),
        "run_command" | "file.save" | "write_file" | "edit_file"
    );
    html! {
        (who) " " (verb) " "
        @if detail_first && !ev.detail.is_empty() { code { (ev.detail) } " dans " }
        @if fr == "fait" { code { (ev.label) } " " }
        @if ev.label.starts_with("container.") { code { (ev.detail) } }
        @if let Some(p) = &ev.project { b { (p) } }
    }
}

// ---------- Request context and shell ----------

pub struct Ctx {
    pub st: AppState,
    pub projects: Vec<Project>,
    /// Cached live status per project (state included).
    pub stats: HashMap<String, Status>,
    pub host: Host,
    pub update: UpdateInfo,
    pub admin: bool,
    pub passkey: Option<(i64, String)>,
    /// Passkeys of the signed-in profile.
    pub passkey_count: usize,
    pub theme: Option<&'static str>,
    /// Who is signed in; `projects` only holds what this profile may see.
    pub profile: db::Profile,
    /// Hue of each project (its colour everywhere: avatar, allocation bar…).
    pub colors: HashMap<String, i64>,
    /// Version of each project's logo, for the ones that have one.
    pub logos: HashMap<String, i64>,
    /// Icon chosen for a container of a project, by container.
    pub icons: HashMap<String, String>,
    /// Projects of several containers this profile sees (`projects` holds their containers).
    pub stacks: Vec<db::Stack>,
}

impl Ctx {
    /// The project's own colour (random hue, kept), as a CSS colour.
    pub fn color(&self, name: &str) -> String {
        format!(
            "hsl({} 62% 56%)",
            self.colors.get(name).copied().unwrap_or(25)
        )
    }
    /// The name shown for a project, project of several containers or container, by its
    /// identifier: its own name (« Le Fournil »), else the identifier.
    pub fn label<'a>(&'a self, name: &'a str) -> &'a str {
        if let Some(s) = self.stacks.iter().find(|s| s.name == name) {
            return s.label();
        }
        self.projects
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.label())
            .unwrap_or(name)
    }
    /// Project avatar: its logo, else tinted with its colour, initials or `icon` (game servers).
    pub fn avatar(&self, name: &str, class: &str, icon_name: Option<&str>) -> Markup {
        html! {
            @if let Some(v) = self.logos.get(name) {
                img class={"avatar pc " (class)} style={"--pc:" (self.color(name))} src={"/projects/" (name) "/logo?v=" (v)} alt="";
            } @else {
                span class={"avatar pc " (class)} style={"--pc:" (self.color(name))} {
                    @if let Some(i) = icon_name { (icon(i)) } @else { (initials(self.label(name))) }
                }
            }
        }
    }
    pub fn hue(&self, name: &str) -> i64 {
        self.colors.get(name).copied().unwrap_or(25)
    }
    /// The project of several containers `p` belongs to, when this profile sees it.
    pub fn stack_of(&self, p: &Project) -> Option<&db::Stack> {
        let s = p.stack.as_deref()?;
        self.stacks.iter().find(|x| x.name == s)
    }
    /// Projects as the list shows them: a project of several containers counts once.
    pub fn project_count(&self) -> usize {
        self.stacks.len()
            + self
                .projects
                .iter()
                .filter(|p| self.stack_of(p).is_none())
                .count()
    }
    pub fn names(&self) -> Vec<String> {
        self.projects.iter().map(|p| p.name.clone()).collect()
    }
    pub fn status(&self, name: &str) -> Status {
        self.stats.get(name).cloned().unwrap_or_else(|| Status {
            state: "absent".into(),
            ..Default::default()
        })
    }
    pub fn version(&self) -> String {
        self.update
            .local
            .as_deref()
            .map(|s| s[..7.min(s.len())].to_string())
            .unwrap_or_else(|| "dev".into())
    }
    pub fn host_name(&self) -> &str {
        if self.host.name.is_empty() {
            "serveur"
        } else {
            &self.host.name
        }
    }
    pub fn default_mb(&self) -> i64 {
        self.st.default_mb()
    }
    pub fn default_cpus(&self) -> f64 {
        self.st.default_cpus()
    }
}

/// Authenticates and gathers what the shell needs. Statuses come from the collector's
/// cache, so building the context never waits on Docker.
pub fn ctx(st: &AppState, jar: &CookieJar) -> Result<Ctx, Response> {
    let profile = session::current_profile(st, jar)
        .ok_or_else(|| axum::response::Redirect::to("/login").into_response())?;
    let c = st.db.lock().unwrap();
    let mut projects = db::list_projects(&c).unwrap_or_default();
    let mut stacks = db::list_stacks(&c);
    let colors = db::colors(
        &c,
        &projects
            .iter()
            .map(|p| p.name.clone())
            .chain(stacks.iter().map(|s| s.name.clone()))
            .collect::<Vec<_>>(),
    );
    let logos = db::logo_versions(&c);
    let icons = db::container_icons(&c);
    projects.retain(|p| profile.sees(&p.name));
    stacks.retain(|s| profile.sees(&s.name));
    let passkey_count = db::passkey_rows(&c)
        .iter()
        .filter(|k| k.profile_id == profile.id)
        .count();
    let admin = db::setting(&c, crate::mcp_admin::ENABLED).is_some();
    drop(c);
    Ok(Ctx {
        st: st.clone(),
        stats: st.stats.lock().unwrap().clone(),
        host: st.host.lock().unwrap().clone(),
        update: st.update.lock().unwrap().clone(),
        admin,
        passkey: session::current_passkey(st, jar),
        passkey_count,
        theme: theme(jar),
        projects,
        profile,
        colors,
        logos,
        icons,
        stacks,
    })
}

/// Same as `ctx`, for administrator-only pages.
pub fn ctx_admin(st: &AppState, jar: &CookieJar) -> Result<Ctx, Response> {
    let ctx = ctx(st, jar)?;
    if ctx.profile.admin {
        Ok(ctx)
    } else {
        Err(Oops::forbidden().in_app(&ctx))
    }
}

/// What an error page says: code, label, title, sentence and the main way out.
pub struct Oops<'a> {
    code: u16,
    label: &'a str,
    title: &'a str,
    message: String,
    back: (&'a str, &'a str),
}

impl Oops<'_> {
    pub fn forbidden() -> Self {
        Oops {
            code: 403,
            label: "accès refusé",
            title: "Ton profil n'a pas accès à cette page",
            message:
                "Demande à l'administrateur de DevHub d'élargir les autorisations de ton profil."
                    .into(),
            back: ("Tableau de bord", "/"),
        }
    }
    /// A project that doesn't exist (deleted, renamed) or that this profile can't see.
    pub fn project(name: &str) -> Self {
        let message = if name.is_empty() {
            "Ce projet n'existe pas, ou ton profil ne peut pas le voir.".to_string()
        } else {
            format!("« {name} » n'existe pas, a été renommé ou supprimé, ou ton profil ne peut pas le voir.")
        };
        Oops {
            code: 404,
            label: "projet introuvable",
            title: "Ce projet est introuvable",
            message,
            back: ("Voir les projets", "/projects"),
        }
    }
    /// Any other unknown address.
    pub fn page() -> Self {
        Oops {
            code: 404,
            label: "page introuvable",
            title: "Cette page n'existe pas",
            message: "L'adresse est peut-être mal tapée, ou la page a été déplacée.".into(),
            back: ("Tableau de bord", "/"),
        }
    }

    fn body(&self, in_app: bool) -> Markup {
        html! {
            div class={ "err" @if in_app { " in-app" } } {
                @if !in_app { a.err-brand href="/" { span.err-dot {} "DevHub" } }
                p.err-code { (self.code) span { "." } }
                p.err-label { (self.label) }
                h1 { (self.title) }
                p.err-msg { (self.message) }
                div.err-acts {
                    a.btn.primary href=(self.back.1) { (self.back.0) }
                    button.btn type="button" onclick="history.length > 1 ? history.back() : location.assign('/')" { "Page précédente" }
                }
            }
        }
    }

    /// Inside the usual layout, for a page that already has its context.
    pub fn in_app(self, ctx: &Ctx) -> Response {
        let code = axum::http::StatusCode::from_u16(self.code)
            .unwrap_or(axum::http::StatusCode::NOT_FOUND);
        let title = format!("{} · {}", self.title, self.code);
        let nav = if self.back.1 == "/projects" {
            Nav::Projects
        } else {
            Nav::Menu
        };
        (
            code,
            render(
                ctx,
                Shell {
                    title: &title,
                    nav,
                    crumbs: vec![],
                    actions: html! {},
                },
                self.body(true),
            ),
        )
            .into_response()
    }

    /// Inside the usual layout (menu, top bar) for a signed-in profile, on its own otherwise.
    pub fn response(self, st: &AppState, jar: &CookieJar) -> Response {
        let code = axum::http::StatusCode::from_u16(self.code)
            .unwrap_or(axum::http::StatusCode::NOT_FOUND);
        let title = format!("{} · {}", self.title, self.code);
        let page = match ctx(st, jar) {
            Ok(ctx) => return self.in_app(&ctx),
            Err(_) => html! {
                (DOCTYPE)
                html lang="fr" {
                    head { (head(&format!("{title} · DevHub"))) }
                    body.errpage { main { (self.body(false)) } }
                }
            },
        };
        (code, page).into_response()
    }
}

#[derive(PartialEq, Clone, Copy)]
pub enum Nav<'a> {
    Overview,
    Projects,
    Project(&'a str),
    Claude,
    Passkeys,
    Audit,
    Resources,
    Volumes,
    Images,
    Update,
    Menu,
    /// How DevHub is reached: domain name or the server's IP, and the move between them.
    Address,
    /// Réseau: web addresses, open ports, private networks and links of every project.
    Network,
}

pub struct Shell<'a> {
    pub title: &'a str,
    pub nav: Nav<'a>,
    /// (label, link); the last one is the current page.
    pub crumbs: Vec<(String, Option<String>)>,
    pub actions: Markup,
}

pub fn render(ctx: &Ctx, sh: Shell, body: Markup) -> Markup {
    // Pages outside a project get a "← parent" link when their parent is a real page.
    let back = match sh.nav {
        Nav::Project(_) => None,
        _ => sh.crumbs.len().checked_sub(2).and_then(|i| {
            sh.crumbs[i]
                .1
                .as_ref()
                .filter(|l| *l != "/")
                .map(|l| (l.clone(), sh.crumbs[i].0.clone()))
        }),
    };
    let h = &ctx.host;
    let grid = body.0.contains("data-icon-grid");
    html! {
        (DOCTYPE)
        html lang="fr" data-theme=[ctx.theme] {
            head { (head(&format!("{} · DevHub", sh.title))) }
            // Where the page hears that DevHub is about to restart (app.js).
            body data-watch="/live/events" {
                div.app {
                    header.topbar {
                        div.srv-chip title="Serveur" {
                            span class={"dot " (if h.mem_total_mb > 0 { "running" } else { "unknown" })} {}
                            (ctx.host_name()) " · " (h.ncpu) " vCPU / " (format!("{:.0}", h.mem_total_mb as f64 / 1024.0)) " Go"
                        }
                        form.search method="get" action="/projects" role="search" {
                            label.sr for="q" { "Filtrer les projets" }
                            input #q type="search" name="q" placeholder="Filtrer les projets…";
                            kbd { "/" }
                        }
                        div.acts {
                            @if ctx.profile.admin { span.upd-slot { (update_pill(ctx)) } }
                            (sh.actions)
                            @if ctx.profile.admin { a.btn.primary href="/projects/new" { "Nouveau projet" } }
                        }
                    }
                    (sidebar(ctx, sh.nav))
                    div.main {
                        header.mobile-head {
                            (logo(22)) span { "DevHub" }
                            div.end {
                                @if ctx.profile.admin { span.upd-slot { (update_pill(ctx)) } }
                                button.icon-btn type="button" data-theme-toggle title="Thème" aria-label="Changer de thème" { (icon("sun")) }
                            }
                        }
                        main.content {
                            @if let Some((l, label)) = back { a.back href=(l) { "← " (label) } }
                            (body)
                        }
                    }
                    (bottom_nav(sh.nav, ctx.profile.admin))
                }
                // Outside the part app.js swaps between pages: it adopts it once (adoptIcons).
                @if grid { (ctxmenu::icon_grid()) }
            }
        }
    }
}

/// The update badge of the top bar: new versions (a pill that opens their list and
/// "Installer"), an installation in progress, a failed one, or "À jour" for two minutes
/// after a deployment.
pub fn update_pill(ctx: &Ctx) -> Markup {
    let u = &ctx.update;
    let last = crate::db::deploys(&ctx.st.db.lock().unwrap(), 1)
        .into_iter()
        .next();
    let target = u.target.clone().unwrap_or_default();
    let short = |s: &str| s[..7.min(s.len())].to_string();
    let failed = !u.running
        && u.available()
        && last
            .as_ref()
            .is_some_and(|d| d.ok == Some(false) && target.starts_with(&d.sha));
    let just_done = !u.running
        && !u.available()
        && last.as_ref().is_some_and(|d| {
            d.ok == Some(true) && d.finished_at.is_some_and(|f| crate::db::now() - f < 120)
        });
    html! {
        @if u.running {
            @let pct = crate::updater::progress(&ctx.st, u).pct.floor() as i64;
            a.update-pill.running href="/update" title="Suivre l'installation" {
                svg.ring width="16" height="16" viewBox="0 0 16 16" aria-hidden="true" {
                    circle cx="8" cy="8" r="6" {}
                    circle.v cx="8" cy="8" r="6" stroke-dasharray={(pct as f64 * 0.377) " 38"} {}
                }
                span { "Installation · " (pct) " %" }
            }
        } @else if failed {
            a.update-pill.failed href="/update" { (icon_c("alert", "sm")) span { "Mise à jour échouée" } }
        } @else if u.available() {
            details.upd-pop {
                summary.update-pill.avail { span.pdot {} span { "Mise à jour · " (u.pending.len()) } }
                div.upd-menu {
                    div.h {
                        b { (u.pending.len()) " nouveauté" @if u.pending.len() > 1 { "s" } " à installer" }
                        span { "de " b.mono { (short(u.local.as_deref().unwrap_or(""))) } " vers " b.mono.accent { (short(&target)) } " · environ 1 min" }
                    }
                    ol {
                        @for (i, c) in u.pending.iter().take(6).enumerate() {
                            li { span class=(if i == 0 { "d new" } else { "d" }) {} span.m { (c.message) } span.when { @if let Some(t) = c.date { (ago(t)) } } }
                        }
                        @if u.pending.len() > 6 { li.more { "+ " (u.pending.len() - 6) " autre(s)" } }
                    }
                    div.f {
                        span { "Tes projets continuent de tourner." }
                        a.link href="/update" { "Détails" }
                        form.inline method="post" action="/update/apply" { button.btn.sm.primary { "Installer" } }
                    }
                }
            }
        } @else if just_done {
            a.update-pill.done href="/update" { (icon_c("check", "sm")) span { "À jour" } }
        }
    }
}

/// Pages of the "Paramètres" category, for this profile: (nav, link, label, badge).
fn settings_links(
    ctx: &Ctx,
) -> Vec<(
    Nav<'static>,
    &'static str,
    &'static str,
    Option<(String, bool)>,
)> {
    let mut v = Vec::new();
    if ctx.profile.admin {
        v.push((
            Nav::Claude,
            "/ia",
            "Assistants IA",
            ctx.admin.then(|| ("admin".to_string(), false)),
        ));
    }
    v.push((
        Nav::Passkeys,
        "/security",
        "Mon profil",
        Some((ctx.passkey_count.to_string(), false)),
    ));
    if ctx.profile.admin {
        v.push((Nav::Resources, "/resources", "Ressources", None));
        v.push((Nav::Address, "/address", "Adresse et domaine", None));
        v.push((Nav::Audit, "/audit", "Journal", None));
        v.push((
            Nav::Update,
            "/update",
            "Mise à jour",
            ctx.update
                .available()
                .then(|| (ctx.update.pending.len().to_string(), true)),
        ));
    }
    v
}

/// A project pinned in the menu: one of a single container, or of several (never one of
/// their containers).
struct Pin<'a> {
    name: &'a str,
    label: &'a str,
    href: String,
    icon: Option<&'static str>,
    /// Class of its dot.
    state: String,
    /// What the row says on the right: its state, or how many containers are up.
    end: String,
    /// Its dot follows /live/stats (projects of a single container).
    live: bool,
}

/// The pinned projects this profile sees, by name.
fn pins(ctx: &Ctx) -> Vec<Pin<'_>> {
    let mut v: Vec<Pin> = ctx
        .projects
        .iter()
        .filter(|p| p.pinned && p.stack.is_none())
        .map(|p| {
            let state = crate::ops::shown_state(&ctx.st, &p.name, &ctx.status(&p.name).state);
            Pin {
                name: &p.name,
                label: p.label(),
                href: format!("/projects/{}", p.name),
                icon: p.is_game().then_some("cube"),
                end: state_label(&state).to_lowercase(),
                state,
                live: true,
            }
        })
        .collect();
    for s in ctx.stacks.iter().filter(|s| s.pinned) {
        let members: Vec<&Project> = ctx
            .projects
            .iter()
            .filter(|p| p.stack.as_deref() == Some(s.name.as_str()))
            .collect();
        let on = members
            .iter()
            .filter(|p| ctx.status(&p.name).state == "running")
            .count();
        v.push(Pin {
            name: &s.name,
            label: s.label(),
            href: format!("/stacks/{}", s.name),
            icon: None,
            state: stack::online_class(on, members.len()).to_string(),
            end: format!("{on}/{}", members.len()),
            live: false,
        });
    }
    v.sort_by(|a, b| a.name.cmp(b.name));
    v
}

fn is_settings(nav: Nav) -> bool {
    matches!(
        nav,
        Nav::Address | Nav::Claude | Nav::Passkeys | Nav::Resources | Nav::Audit | Nav::Update
    )
}

/// The menu: a rail of icons that unfolds over the page (labels, pinned projects) while
/// the pointer or the keyboard focus is in it.
fn sidebar(ctx: &Ctx, nav: Nav) -> Markup {
    let on = |b: bool| if b { "on" } else { "" };
    let pinned = pins(ctx);
    let item = |href: &str, active: bool, ic: &str, label: &str, extra: Markup| {
        html! {
            a class={"ritem " (on(active))} href=(href) aria-label=(label) aria-current=[active.then_some("page")] {
                span.ric { (icon(ic)) }
                span.rlbl { (label) }
                (extra)
            }
        }
    };
    html! {
        aside.sidebar.rail {
            div.rail-in {
                a.rbrand href="/" aria-label="DevHub" {
                    span.ric { (logo(24)) }
                    span.rlbl { b { "DevHub" } span.ver title="Version installée" { (ctx.version()) } }
                }
                nav.rnav aria-label="Sections" {
                    (item("/", nav == Nav::Overview, "grid", "Vue d'ensemble", html! {}))
                    (item("/projects", matches!(nav, Nav::Projects | Nav::Project(_)), "box", "Projets", html! { span.rend.mono { (ctx.project_count()) } }))
                    (item("/network", nav == Nav::Network, "network", "Réseau", html! {}))
                    @if ctx.profile.admin {
                        (item("/images", nav == Nav::Images, "layers", "Images", html! {}))
                        (item("/volumes", nav == Nav::Volumes, "disk", "Volumes", html! {}))
                    }
                }
                @if !pinned.is_empty() {
                    div.rsep { span.rlbl { "Épinglés" } }
                    nav.rnav.rpins aria-label="Projets épinglés" {
                        @for pin in &pinned {
                            @let active = nav == Nav::Project(pin.name);
                            a class={"ritem rpin " (on(active))} href=(pin.href) aria-label=(pin.label) aria-current=[active.then_some("page")] {
                                span.ric { (ctx.avatar(pin.name, "sm", pin.icon)) span class={"dot " (pin.state)} data-live=[pin.live.then(|| format!("{}:dot", pin.name))] {} }
                                span.rlbl { (pin.label) }
                                span.rend { (pin.end) }
                            }
                        }
                    }
                }
                span.rspace {}
                @if ctx.profile.admin {
                    nav.rnav aria-label="Assistants IA" {
                        a class={"ritem rclaude " (on(nav == Nav::Claude))} href="/ia" aria-label="Assistants IA" aria-current=[(nav == Nav::Claude).then_some("page")] {
                            span.rsheen aria-hidden="true" {}
                            span.ric { (icon("sparkles2")) }
                            span.rlbl { "Assistants IA" }
                            span.rend { span.rtag { "MCP" } }
                        }
                    }
                }
                // The profile row opens the "Paramètres" category, upwards.
                details.rme-menu {
                    summary class={"rme " (on(is_settings(nav) && nav != Nav::Claude))} aria-label="Paramètres" {
                        span.ric { (profile_avatar(&ctx.profile, "sm")) @if ctx.update.available() { span.rbadge title="Mise à jour disponible" {} } @else { span.rbadge hidden {} } }
                        span.rlbl { b { (ctx.profile.name) } span { (ctx.profile.role()) } }
                        span.rend { (icon_c("chevron-down", "sm")) }
                    }
                    nav.rnav.rsettings aria-label="Paramètres" {
                        div.rsep { span.rlbl { "Paramètres" } }
                        @for (n, link, label, badge) in settings_links(ctx).into_iter().filter(|l| l.0 != Nav::Claude) {
                            a class={"ritem rsub " (on(n == nav))} href=(link) aria-current=[(n == nav).then_some("page")] {
                                span.rlbl { (label) }
                                @if let Some((b, solid)) = badge {
                                    @if b == "admin" { span.rend { span.tag-admin { "admin" } } }
                                    @else { span.rend { span class=(if solid { "count solid" } else { "count" }) { (b) } } }
                                }
                            }
                        }
                        div.rme-acts {
                            button.btn.ghost.sm type="button" data-theme-toggle { (icon_c("sun", "sm")) "Thème" }
                            @let (href, label) = crate::i18n::other();
                            a.btn.ghost.sm href=(href) lang=(if label == "English" { "en" } else { "fr" }) { (icon_c("globe", "sm")) (label) }
                            a.btn.ghost.sm href=(SOURCE_URL) target="_blank" rel="noopener" title=(STAR_HINT) { (icon_c("github", "sm")) "Une étoile sur GitHub" }
                            form.inline method="post" action="/logout" { button.btn.ghost.sm { (icon_c("logout", "sm")) "Déconnexion" } }
                        }
                    }
                }
            }
        }
    }
}

fn bottom_nav(nav: Nav, admin: bool) -> Markup {
    let on = |b: bool| if b { "on" } else { "" };
    html! {
        nav.bottom-nav aria-label="Navigation" {
            a class=(on(nav == Nav::Overview)) href="/" { (icon("grid")) "Accueil" }
            a class=(on(matches!(nav, Nav::Projects | Nav::Project(_)))) href="/projects" { (icon("box")) "Projets" }
            a class=(on(nav == Nav::Network)) href="/network" { (icon("network")) "Réseau" }
            @if admin {
                a class=(on(nav == Nav::Images)) href="/images" { (icon("layers")) "Images" }
                a class=(on(nav == Nav::Volumes)) href="/volumes" { (icon("disk")) "Volumes" }
            }
            a class=(on(matches!(nav, Nav::Menu) || is_settings(nav))) href="/menu" { (icon("sliders")) "Paramètres" }
        }
    }
}

/// Mobile "Paramètres" page: the category the desktop opens from the profile row.
pub async fn menu(
    axum::extract::State(st): axum::extract::State<AppState>,
    jar: CookieJar,
) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let row = "width:100%;background:none;border:0;border-top:1px solid var(--line);font:inherit;color:inherit;cursor:pointer;text-align:left";
    let body = html! {
        div.page-head { div { h1 { "Paramètres" } p.lead { (ctx.profile.name) " · " (ctx.profile.role()) } } }
        div.card {
            @for (_, link, label, badge) in settings_links(&ctx) {
                a.list-row href=(link) {
                    span.t { (label) }
                    @if let Some((b, solid)) = badge { @if b == "admin" { span.tag-admin { "admin" } } @else { span class=(if solid { "count solid" } else { "count" }) { (b) } } }
                }
            }
            @if ctx.profile.admin { a.list-row href="/projects/new" { span.t { "Nouveau projet" } } }
            button.list-row type="button" data-theme-toggle style=(row) { span.t { "Changer de thème" } }
            @let (href, label) = crate::i18n::other();
            a.list-row href=(href) { span.t { (label) } }
            a.list-row href=(SOURCE_URL) target="_blank" rel="noopener" title=(STAR_HINT) { span.t { "Une étoile sur GitHub" } span.dim { "↗" } }
            form method="post" action="/logout" { button.list-row style={(row) ";color:var(--err)"} { span.t { "Déconnexion" } } }
        }
        p.help style="margin-top:16px" { (ctx.host_name()) " · version " (ctx.version()) }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Paramètres",
            nav: Nav::Menu,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Paramètres".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}

// ---------- Empty-state illustrations ----------

pub fn ill(kind: &str) -> Markup {
    let svg = match kind {
        "projects" => {
            r##"<svg class="ill" viewBox="0 0 120 90" fill="none" stroke-width="2" stroke-linejoin="round"><path d="M60 10l20 11v22L60 54 40 43V21z" stroke="#b4541f"/><path d="M40 21l20 11 20-11M60 32v22" stroke="#b4541f"/><path d="M22 52l9 5v10l-9 5-9-5V57zM98 50l9 5v10l-9 5-9-5V55z" stroke="currentColor" opacity=".45"/><path d="M60 66v10M55 71h10" stroke="currentColor"/></svg>"##
        }
        "folder" => {
            r##"<svg class="ill" viewBox="0 0 120 90" fill="none" stroke-width="2"><path d="M28 28a4 4 0 0 1 4-4h16l6 6h34a4 4 0 0 1 4 4v30a4 4 0 0 1-4 4H32a4 4 0 0 1-4-4z" stroke="#b4541f"/><path d="M52 48h4M60 48h4M68 48h4" stroke="currentColor" opacity=".6"/><circle cx="98" cy="18" r="3" fill="#b4541f"/><circle cx="22" cy="70" r="2" fill="currentColor"/></svg>"##
        }
        _ => {
            r##"<svg class="ill" viewBox="0 0 120 90" fill="none" stroke-width="2"><rect x="36" y="10" width="44" height="58" rx="5" stroke="currentColor"/><path d="M45 26h26M45 35h20M45 44h14" stroke="currentColor" opacity=".55"/><circle cx="78" cy="62" r="9" stroke="currentColor"/><path d="m85 69 8 8" stroke="#b4541f"/></svg>"##
        }
    };
    PreEscaped(svg.to_string())
}

pub fn empty(kind: &str, title: &str, text: Markup, action: Markup) -> Markup {
    html! { div.empty { (ill(kind)) h3 { (title) } p { (text) } (action) } }
}

/// "il y a 4 min"
pub fn ago(ts: i64) -> String {
    timefmt::relative(ts)
}

/// The update badge alone, fetched again by the pages when /live/stats says it changed.
pub async fn update_pill_part(
    axum::extract::State(st): axum::extract::State<AppState>,
    jar: CookieJar,
) -> Result<Markup, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    Ok(update_pill(&ctx))
}

/// The `pattern` attribute of a field that must hold exactly `s` (« Tape blog pour confirmer »).
/// Browsers compile `pattern` with the `v` flag, which refuses an escaped character that is not
/// regex syntax (`\-`, `\_`…): the whole pattern is then ignored. Only syntax characters are
/// escaped; the server still compares the value itself.
pub fn exact_pattern(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(
            c,
            '^' | '$'
                | '\\'
                | '.'
                | '*'
                | '+'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '|'
                | '/'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devhub_icon_only_on_its_own_pages() {
        let panel = head("DevHub").into_string();
        assert!(panel.contains(FAVICON));
        // Private page and proxy errors, served on a project's host.
        let project = head_at("Projet arrêté", "https://devhub.example.com").into_string();
        assert!(!project.contains(FAVICON));
        assert!(project.contains(r#"<link rel="icon" href="data:,">"#));
    }
    #[test]
    fn exact_pattern_keeps_dashes_plain() {
        // `\-` outside a class is « Invalid escape » with the `v` flag: the check vanished.
        assert_eq!(exact_pattern("blog-app"), "blog-app");
        assert_eq!(exact_pattern("shop_2"), "shop_2");
        assert_eq!(exact_pattern("a.b"), "a\\.b");
        assert_eq!(
            exact_pattern("x(1)+[y]|z/$^?*{}\\"),
            "x\\(1\\)\\+\\[y\\]\\|z\\/\\$\\^\\?\\*\\{\\}\\\\"
        );
        // Nothing but syntax characters gets a backslash.
        for c in (0x20u8..0x7f).map(char::from) {
            let e = exact_pattern(&c.to_string());
            if e.len() == 2 {
                assert!("^$\\.*+?()[]{}|/".contains(c), "{c} must stay plain");
            }
        }
    }

    #[test]
    fn written_patterns_are_valid_with_the_v_flag() {
        // In a class, a bare `-` next to `]` or `[` is « Invalid character class » with `v`.
        for (file, src) in [
            ("project.rs", include_str!("project.rs")),
            ("network.rs", include_str!("network.rs")),
            ("stack.rs", include_str!("stack.rs")),
            ("volmap.rs", include_str!("volmap.rs")),
            ("setup.rs", include_str!("setup.rs")),
            ("address.rs", include_str!("address.rs")),
        ] {
            for part in src.split("pattern=\"").skip(1) {
                // The attribute as the browser gets it (Rust's `\\` is one backslash).
                let pat = part[..part.find('"').unwrap_or(part.len())].replace("\\\\", "\\");
                let c: Vec<char> = pat.chars().collect();
                let mut i = 0;
                while i < c.len() {
                    if c[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if c[i] == '-' {
                        let after_open = i > 0 && c[i - 1] == '[' && (i < 2 || c[i - 2] != '\\');
                        let before_close = c.get(i + 1) == Some(&']');
                        assert!(!after_open && !before_close, "{file}: pattern {pat}");
                    }
                    i += 1;
                }
            }
        }
    }
}
