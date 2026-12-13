//! `/discover`: the library working as a metasearch. The page answers with
//! what is true before anyone searches — the engines it reaches, the
//! owner's own shelves — and leaves the sites to the island, which reads
//! the `/api/v2/search` stream.
//!
//! The page also keeps two small routes of its own: `resolve` turns a
//! provider and a site id into the work tracking has made of it (the
//! track answer only names a job), and `track` is the form fallback that
//! starts tracking an address for a browser without JavaScript.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use url::Url;
use wf_store::{LibraryQuery, LibrarySort, Store};
use wf_ui::pages::{DiscoverEndpoints, DiscoverVm, EngineVm, LIBRARY_LIMIT, LibHit, UrlTarget};
use wf_web::ports::{JobRequest, job_keys, job_kinds};

use super::Pages;
use super::shared::{PageQuery, SignedIn, csrf_of, gone_wrong, html, json_err, json_ok, theme_of};

/// Discover, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/discover", get(discover_page))
        .route("/discover/library", get(discover_library))
        .route("/discover/resolve", get(discover_resolve))
        .route("/discover/track", post(discover_track))
}

/// The page's own query: the search box's words, whether AO3 was asked
/// for, and whether tracking was just started here.
#[derive(Debug, Default, Deserialize)]
pub struct DiscoverQuery {
    theme: Option<String>,
    q: Option<String>,
    ao3: Option<String>,
    started: Option<String>,
}

async fn discover_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<DiscoverQuery>,
    headers: HeaderMap,
) -> Response {
    let page_query = PageQuery {
        theme: query.theme.clone(),
        ..PageQuery::default()
    };
    let (theme, cookie) = theme_of(&page_query, &headers);
    let q = query.q.unwrap_or_default();
    let trimmed = q.trim();

    // The engines a search reaches, as the search port reports them: the
    // registry's search-capable engines, with the configuration's off ones.
    let engines: Vec<EngineVm> = pages
        .web
        .ports
        .search
        .as_ref()
        .map(|search| search.engines())
        .unwrap_or_default()
        .into_iter()
        .map(|engine| EngineVm {
            provider: engine.provider,
            name: engine.name,
            disabled: engine.disabled,
            on_request: engine.on_request,
        })
        .collect();

    // An address an engine handles is not a query: it is offered to be
    // tracked instead.
    let url_target = url_target(trimmed, &pages.web.registry);

    // The owner's own shelves answer first, and on the page.
    let (library, library_more) = if trimmed.is_empty() || url_target.is_some() {
        (Vec::new(), false)
    } else {
        match library_hits(&pages.web.store, trimmed).await {
            Ok(answer) => answer,
            Err(err) => {
                tracing::error!(error = %err, "the library search failed");
                return gone_wrong(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The library did not answer",
                    "The search of your shelves failed. The log says why; nothing was lost.",
                );
            }
        }
    };

    let vm = DiscoverVm {
        q,
        ao3: matches!(query.ao3.as_deref(), Some("1" | "true" | "on")),
        library,
        engines,
        url_target,
        started: matches!(query.started.as_deref(), Some("1" | "true")),
        library_more,
        endpoints: DiscoverEndpoints {
            search: "/api/v2/search".to_owned(),
            resolve: "/discover/resolve".to_owned(),
            track: "/discover/track".to_owned(),
            library: "/discover/library".to_owned(),
        },
    };
    html(
        wf_ui::pages::discover_layout(theme, &csrf_of(&auth.0.0), &vm, false),
        StatusCode::OK,
        cookie,
    )
}

/// The shelf's answers to `q`: the shelf narrowed by its words — the search
/// the Library page runs, in title order — and whether more of the shelf
/// answers than one page of this one shows. The rest are the shelf's own.
async fn library_hits(store: &Store, q: &str) -> wf_core::Result<(Vec<LibHit>, bool)> {
    let mut items = store
        .library()
        .list(&LibraryQuery {
            search: Some(q.to_owned()),
            sort: LibrarySort::Title,
            limit: LIBRARY_LIMIT + 1,
            ..LibraryQuery::default()
        })
        .await?;
    let more = i64::try_from(items.len()).unwrap_or(i64::MAX) > LIBRARY_LIMIT;
    items.truncate(usize::try_from(LIBRARY_LIMIT).unwrap_or(items.len()));
    let hits = items
        .into_iter()
        .map(|item| LibHit {
            work_id: item.work_id.0,
            title: item.title,
            author: item.author,
            kind: item.kind.as_str().to_owned(),
        })
        .collect();
    Ok((hits, more))
}

/// `GET /discover/library?q=` — the same answers as JSON, for a search the
/// island runs: the library's half of the metasearch follows what is typed,
/// as the sites' half does.
async fn discover_library(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Query(query): Query<ShelfQuery>,
) -> Response {
    let q = query.q.unwrap_or_default();
    let trimmed = q.trim();
    // An address is not searched, and neither is nothing.
    let answer = if trimmed.is_empty() || url_target(trimmed, &pages.web.registry).is_some() {
        Ok::<_, wf_core::Error>((Vec::new(), false))
    } else {
        library_hits(&pages.web.store, trimmed).await
    };
    match answer {
        Ok((hits, more)) => json_ok(serde_json::json!({
            "q": q,
            "hits": hits.iter().map(LibHit::as_json).collect::<Vec<_>>(),
            "more": more,
        })),
        Err(err) => json_err(err),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ShelfQuery {
    q: Option<String>,
}

/// The engine that owns `input`, when `input` is the address of a story.
fn url_target(input: &str, registry: &wf_engine::Registry) -> Option<UrlTarget> {
    if !input.starts_with("http://") && !input.starts_with("https://") {
        return None;
    }
    let url = Url::parse(input).ok()?;
    let (engine, reference) = registry.by_url(&url)?;
    Some(UrlTarget {
        provider: reference.provider.as_str().to_owned(),
        engine: engine.descriptor().display_name.clone(),
        ext_id: reference.ext_id,
        url: reference.url.to_string(),
    })
}

/// `GET /discover/resolve?provider=&ext_id=` — the work a location has
/// become, once tracking has made it one. The track answer only names a
/// job; the island asks here when the job is done.
async fn discover_resolve(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Query(query): Query<ResolveQuery>,
) -> Response {
    let source = match pages
        .web
        .store
        .sources()
        .by_provider_ext(query.provider.trim(), query.ext_id.trim())
        .await
    {
        Ok(source) => source,
        Err(err) => return json_err(err),
    };
    json_ok(serde_json::json!({
        "work_id": source.map(|source| source.work_id.0),
    }))
}

#[derive(Debug, Deserialize)]
struct ResolveQuery {
    provider: String,
    ext_id: String,
}

/// `POST /discover/track` — the form fallback: start tracking the address
/// the query was, then come back to the page. The CSRF token rides in the
/// form; the middleware has checked it before this runs.
async fn discover_track(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Form(form): Form<TrackForm>,
) -> Response {
    let url = form.url.trim();
    let Ok(parsed) = Url::parse(url) else {
        return gone_wrong(
            StatusCode::BAD_REQUEST,
            "That is not an address",
            "Tracking needs the address of a story at one of the sites.",
        );
    };
    let Some((_, reference)) = pages.web.registry.by_url(&parsed) else {
        return gone_wrong(
            StatusCode::BAD_REQUEST,
            "No site here handles that address",
            "None of the sites this server follows recognises it. Check the address and try \
             again.",
        );
    };
    let provider = reference.provider.as_str().to_owned();
    let ext_id = reference.ext_id.clone();
    let Some(jobs) = pages.web.ports.jobs.as_ref() else {
        return gone_wrong(
            StatusCode::SERVICE_UNAVAILABLE,
            "Tracking is off",
            "The queue that fetches a story's chapters is not wired into this instance.",
        );
    };
    let started = jobs
        .run_now(
            JobRequest::new(job_kinds::TRACK_SOURCE)
                .dedupe(job_keys::track(&provider, &ext_id))
                .with_payload(serde_json::json!({
                    "url": url,
                    "provider": provider,
                    "ext_id": ext_id,
                    "title": Option::<String>::None,
                })),
        )
        .await;
    match started {
        Ok(_) => Redirect::to(&format!("/discover?q={}&started=1", urlencode(url))).into_response(),
        Err(err) => {
            tracing::error!(error = %err, "tracking could not be queued");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Tracking could not start",
                "The job could not be queued. The log says why; nothing was lost.",
            )
        }
    }
}

#[derive(Debug, Deserialize)]
struct TrackForm {
    url: String,
}

/// Percent-encoding for a query value that is already decoded.
fn urlencode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// The built-in engines, as the app assembles them.
    fn registry() -> wf_engine::Registry {
        wf_engines::build_registry(None)
            .expect("the built-in registry assembles")
            .registry
    }

    #[test]
    fn an_address_the_engines_know_names_the_engine() {
        let registry = registry();
        let target = url_target("https://www.royalroad.com/fiction/21220", &registry)
            .expect("a Royal Road address is known");
        assert_eq!(target.provider, "royalroad");
        assert_eq!(target.ext_id, "21220");

        // Not an address, or an address nobody handles: not a target.
        assert!(url_target("mother of learning", &registry).is_none());
        assert!(
            url_target("https://example.com/fiction/21220", &registry).is_none(),
            "an unknown site is searched as words, not claimed"
        );
        // A chapter page does not name its fiction (the engines' own rule):
        // it goes into the search as words, like any other query.
        assert!(
            url_target(
                "https://www.royalroad.com/fiction/21220/chapter/1",
                &registry
            )
            .is_none()
        );
    }

    #[test]
    fn the_redirect_keeps_the_query() {
        assert_eq!(
            urlencode("https://www.royalroad.com/fiction/21&x=1"),
            "https%3A%2F%2Fwww.royalroad.com%2Ffiction%2F21%26x%3D1"
        );
    }
}
