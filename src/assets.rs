//! The web interface, built into the binary. `build.rs` embeds `web/dist` when it exists.

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// The type and content served for a URL path, or None.
pub fn get(path: &str) -> Option<(&'static str, &'static [u8])> {
    let name = match path.trim_start_matches('/') {
        "" => "index.html",
        name => name,
    };
    let (name, bytes) = ASSETS.iter().find(|(known, _)| *known == name)?;
    let kind = match name.rsplit_once('.').map_or("", |(_, ext)| ext) {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    };
    Some((kind, bytes))
}
