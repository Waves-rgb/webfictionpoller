//! What every page needs from the server: the embedded assets and the
//! content-security policy. The application and the preview serve the same
//! two, so what a page is allowed to do does not depend on which answered.

use std::borrow::Cow;

use axum::Router;
use axum::extract::{Path, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use maud::Markup;

use crate::CSP;
use crate::assets;

/// The embedded assets (`/assets/{*path}`) plus the root-scoped PWA files
/// (`/sw.js`, `/manifest.webmanifest`, `/offline.html` and the root
/// `/apple-touch-icon*.png` paths iOS Safari requests automatically).
pub fn assets_router() -> Router {
    Router::new()
        .route("/assets/{*path}", get(asset))
        .route(
            "/sw.js",
            get(|req: Request| async move { serve_embedded("sw.js", &req) }),
        )
        .route(
            "/manifest.webmanifest",
            get(|req: Request| async move { serve_embedded("manifest.webmanifest", &req) }),
        )
        .route(
            "/offline.html",
            get(|req: Request| async move { serve_embedded("offline.html", &req) }),
        )
        .route(
            "/apple-touch-icon.png",
            get(|req: Request| async move { serve_embedded("icons/apple-touch-icon.png", &req) }),
        )
        .route(
            "/apple-touch-icon-precomposed.png",
            get(|req: Request| async move { serve_embedded("icons/apple-touch-icon.png", &req) }),
        )
}

/// A rendered page as an HTML response.
#[must_use]
pub fn page(markup: Markup) -> Response {
    Html(markup).into_response()
}

/// [`CSP`] on every response of the router this is layered on.
pub async fn content_security_policy(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    response
}

/// Serves an embedded asset, with its pre-compressed variant when the client
/// accepts one (brotli before zstd) and a validator so a reload is a 304.
///
/// An asset whose name carries its content hash is cached for good; a
/// stable-named one (`sw.js`, the manifest, the offline page) is revalidated
/// every time, or a new build would never reach a browser that has the old
/// service worker.
async fn asset(Path(path): Path<String>, request: Request) -> Response {
    serve_embedded(&path, &request)
}

fn serve_embedded(path: &str, request: &Request) -> Response {
    // axum already percent-decoded the path.
    let Some(asset) = assets::asset_by_path(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let accept = request
        .headers()
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();

    let logical = assets::logical_for_path(path);
    let etag: Cow<'_, str> = assets::asset_etag(&logical)
        .map_or_else(|| assets::fallback_etag(asset.bytes).into(), Cow::Borrowed);
    if request
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|given| given.contains(etag.as_ref()))
    {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, quoted(&etag))]).into_response();
    }

    for encoding in ["br", "zstd"] {
        let Some(compressed) = assets::asset_precompressed(&logical, encoding) else {
            continue;
        };
        if !accept
            .split(',')
            .any(|part| part.trim().starts_with(encoding))
        {
            continue;
        }
        let mut response = Response::new(axum::body::Body::from(compressed.bytes));
        with_asset_headers(&mut response, path, asset.mime, &etag);
        response.headers_mut().insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(compressed.encoding),
        );
        return response;
    }

    let mut response = Response::new(axum::body::Body::from(asset.bytes));
    with_asset_headers(&mut response, path, asset.mime, &etag);
    response
}

fn with_asset_headers(response: &mut Response, path: &str, mime: &str, etag: &str) {
    let headers = response.headers_mut();
    if let Ok(value) = mime.parse() {
        headers.insert(header::CONTENT_TYPE, value);
    }
    let cache = if assets::is_versioned(path) {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    } else {
        HeaderValue::from_static("no-cache")
    };
    headers.insert(header::CACHE_CONTROL, cache);
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if path == "sw.js" {
        headers.insert(
            header::HeaderName::from_static("service-worker-allowed"),
            HeaderValue::from_static("/"),
        );
    }
    if let Ok(value) = quoted(etag).parse() {
        headers.insert(header::ETAG, value);
    }
}

fn quoted(etag: &str) -> String {
    format!("\"{etag}\"")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt as _;

    fn app() -> Router {
        Router::new()
            .route("/probe", get(|| async { "probe" }))
            .merge(assets_router())
            .layer(axum::middleware::from_fn(content_security_policy))
    }

    async fn get_path(path: &str, headers: &[(&'static str, &str)]) -> Response {
        let mut request = Request::builder().uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        app()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_policy_is_on_every_response() {
        let response = get_path("/probe", &[]).await;
        assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        assert!(!CSP.contains("unsafe-inline"));
        assert!(!CSP.contains("unsafe-eval"));
    }

    #[tokio::test]
    async fn a_bundled_script_is_compressed_and_cached_for_good() {
        let path = assets::asset_url("app.js").expect("app.js is built");
        let response = get_path(&path, &[("accept-encoding", "br, zstd")]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "br");
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        assert!(response.headers().contains_key(header::ETAG));

        let plain = get_path(&path, &[]).await;
        assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(
            plain.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn the_service_worker_is_revalidated_not_kept() {
        for path in [
            format!("{}sw.js", crate::ASSETS_PREFIX),
            "/sw.js".to_owned(),
        ] {
            let response = get_path(&path, &[]).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
            assert_eq!(response.headers()["service-worker-allowed"], "/");
            let etag = response.headers()[header::ETAG]
                .to_str()
                .unwrap()
                .to_owned();
            let revalidated = get_path(&path, &[("if-none-match", etag.as_str())]).await;
            assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
        }
    }

    #[tokio::test]
    async fn root_pwa_assets_are_served_and_csp_clean() {
        let icon = get_path("/apple-touch-icon.png", &[]).await;
        assert_eq!(icon.status(), StatusCode::OK);
        assert_eq!(icon.headers()[header::CONTENT_TYPE], "image/png");

        let manifest = get_path("/manifest.webmanifest", &[]).await;
        assert_eq!(manifest.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(manifest.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["display"], "standalone");
        assert_eq!(parsed["start_url"], "/inbox");

        let offline = get_path("/offline.html", &[]).await;
        assert_eq!(offline.status(), StatusCode::OK);
        let html = String::from_utf8(
            axum::body::to_bytes(offline.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!html.contains("<style"), "strict CSP: no inline style");
        assert!(
            !html.contains("style=\""),
            "strict CSP: no inline style attr"
        );
        assert!(html.contains("data-offline-list"));
    }

    #[tokio::test]
    async fn an_unknown_asset_is_not_found() {
        let response = get_path("/assets/no-such-file.js", &[]).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_page_is_html() {
        let response = page(maud::html! { p { "hi" } });
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
    }
}
