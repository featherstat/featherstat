//! The dashboard's files. By default they are read from a directory
//! (`--web-dir`, `FEATHERSTAT_WEB_DIR`, default `web/dist`). Built with
//! `--features embed-ui`, the contents of `web/dist` at compile time are also
//! inside the binary, and are served when that directory does not exist — so a
//! release is one file. A directory that does exist always wins, which keeps
//! `npm run build` + reload working during development.

use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::Embed)]
#[folder = "web/dist"]
struct Dist;

/// Whether this binary carries the dashboard.
pub const EMBEDDED: bool = cfg!(feature = "embed-ui");

/// Serve from the binary? Only when it has the files and the directory has none.
pub fn use_embedded(web_dir: &str) -> bool {
    EMBEDDED && !std::path::Path::new(web_dir).join("index.html").is_file()
}

#[cfg(feature = "embed-ui")]
fn file(path: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    <Dist as rust_embed::Embed>::get(path).map(|f| f.data)
}
#[cfg(not(feature = "embed-ui"))]
fn file(_path: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    None
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// The router's fallback: the file asked for, else `index.html` (the app routes on the client).
pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(data) = file(path) {
        // Vite's build output under assets/ carries a content hash in each name
        let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
        return ([(header::CONTENT_TYPE, content_type(path)), (header::CACHE_CONTROL, cache)], data).into_response();
    }
    // a missing asset is a 404, not the app shell with the wrong content type
    if path.starts_with("assets/") || path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match file("index.html") {
        Some(data) => ([(header::CONTENT_TYPE, content_type("index.html")), (header::CACHE_CONTROL, "no-cache")], data).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_and_fallback_choice() {
        assert_eq!(content_type("assets/index-abc.js"), "text/javascript; charset=utf-8");
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(content_type("noext"), "application/octet-stream");
        // a directory that exists always wins over the embedded copy
        let dir = std::env::temp_dir().join(format!("fs-webui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "x").unwrap();
        assert!(!use_embedded(dir.to_str().unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(use_embedded("/nonexistent/featherstat-web"), EMBEDDED);
    }
}
