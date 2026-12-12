//! The escalation ladder: sticky per `(host, route class)`, persisted in the
//! cache index, plus the per-host browser session store.
//!
//! Tiers step up when a host challenges us and step back down after a streak
//! of successes. A solver's `userAgent` + cookies become the host's stored
//! browser session, which is reused instead of re-solving per request.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use wf_core::Result;
use wf_core::fetch::{ClientTier, RouteClass};

use crate::cache::DiskCache;
use crate::transport::SolvedSession;

/// Successes at a tier before it steps back down to the cheaper one.
const STEP_DOWN_STREAK: u32 = 5;

/// A stored browser session (cookies + user agent) for one host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BrowserSession {
    /// The user agent the session was solved with.
    pub user_agent: Option<String>,
    /// Cookies as `(name, value)` pairs.
    pub cookies: Vec<(String, String)>,
}

impl BrowserSession {
    fn to_json(&self) -> Vec<u8> {
        let cookies = self
            .cookies
            .iter()
            .map(|(n, v)| serde_json::json!({"name": n, "value": v}))
            .collect::<Vec<_>>();
        let body = serde_json::json!({
            "user_agent": self.user_agent,
            "cookies": cookies,
        });
        body.to_string().into_bytes()
    }

    fn from_json(bytes: &[u8]) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        let ua = v["user_agent"].as_str().map(str::to_string);
        let cookies = v["cookies"]
            .as_array()?
            .iter()
            .filter_map(|c| {
                Some((
                    c["name"].as_str()?.to_string(),
                    c["value"].as_str()?.to_string(),
                ))
            })
            .collect();
        Some(Self {
            user_agent: ua,
            cookies,
        })
    }

    /// Builds a session from a solver result.
    #[must_use]
    pub fn from_solved(solved: &SolvedSession) -> Self {
        Self {
            user_agent: Some(solved.user_agent.clone()),
            cookies: solved.cookies.clone(),
        }
    }

    /// The `Cookie` header value (`name=value; …`).
    #[must_use]
    pub fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(n, v)| format!("{n}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

/// Stable string key for a route class.
#[must_use]
pub fn class_key(class: RouteClass) -> &'static str {
    match class {
        RouteClass::Feed => "feed",
        RouteClass::Api => "api",
        RouteClass::Page => "page",
        RouteClass::Search => "search",
        RouteClass::Image => "image",
        RouteClass::Binary => "binary",
    }
}

fn ladder_key(host: &str, class: RouteClass) -> String {
    format!("{host}\u{1}{}", class_key(class))
}

/// The escalation ladder + session store.
pub(crate) struct Ladder {
    /// `host\u{1}class` -> `ClientTier` discriminant.
    tiers: Mutex<HashMap<String, ClientTier>>,
    /// `host\u{1}class` -> consecutive successes at the sticky tier.
    streaks: Mutex<HashMap<String, u32>>,
    /// host -> stored browser session.
    sessions: Mutex<HashMap<String, BrowserSession>>,
    disk: Arc<DiskCache>,
}

impl Ladder {
    /// Loads the persisted sticky tiers and sessions.
    ///
    /// # Errors
    /// redb failures.
    pub async fn load(disk: Arc<DiskCache>) -> Result<Self> {
        let tiers = disk
            .load_tiers()
            .await?
            .into_iter()
            .filter_map(|(k, v)| tier_from_discriminant(v).map(|t| (k, t)))
            .collect();
        let sessions = disk
            .load_sessions()
            .await?
            .into_iter()
            .filter_map(|(k, v)| BrowserSession::from_json(&v).map(|s| (k, s)))
            .collect();
        Ok(Self {
            tiers: Mutex::new(tiers),
            streaks: Mutex::new(HashMap::new()),
            sessions: Mutex::new(sessions),
            disk,
        })
    }

    /// The sticky tier for `(host, class)` (default [`ClientTier::Plain`]).
    #[must_use]
    pub fn current(&self, host: &str, class: RouteClass) -> ClientTier {
        self.tiers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&ladder_key(host, class))
            .copied()
            .unwrap_or(ClientTier::Plain)
    }

    /// Sticks `(host, class)` to `tier` and persists it.
    pub async fn promote(&self, host: &str, class: RouteClass, tier: ClientTier) {
        let key = ladder_key(host, class);
        self.tiers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), tier);
        self.streaks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
        if let Err(e) = self.disk.save_tier(&key, tier as u8).await {
            tracing::warn!(key = %key, error = %e, "could not persist ladder tier");
        }
    }

    /// Records a success at `tier`; when the streak is long enough the sticky
    /// tier steps down one level and the new tier is returned.
    pub async fn record_success(
        &self,
        host: &str,
        class: RouteClass,
        tier: ClientTier,
        chain: &[ClientTier],
    ) -> Option<ClientTier> {
        let key = ladder_key(host, class);
        let idx = chain.iter().position(|t| *t == tier)?;
        if idx == 0 {
            return None;
        }
        let streak = {
            let mut streaks = self
                .streaks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let s = streaks.entry(key.clone()).or_insert(0);
            *s = s.saturating_add(1);
            *s
        };
        if streak >= STEP_DOWN_STREAK {
            let down = chain[idx - 1];
            tracing::info!(host, class = class_key(class), from = ?tier, to = ?down, "ladder steps down");
            self.promote(host, class, down).await;
            return Some(down);
        }
        None
    }

    /// Sticky tiers per class for one host (admin UI).
    #[must_use]
    pub fn tiers_for_host(&self, host: &str) -> BTreeMap<String, ClientTier> {
        let tiers = self
            .tiers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = BTreeMap::new();
        for (key, tier) in tiers.iter() {
            if let Some((h, class)) = key.split_once('\u{1}')
                && h == host
            {
                out.insert(class.to_string(), *tier);
            }
        }
        out
    }

    /// The stored browser session for `host`.
    #[must_use]
    pub fn session(&self, host: &str) -> Option<BrowserSession> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(host)
            .cloned()
    }

    /// Stores (and persists) a browser session for `host`.
    pub async fn set_session(&self, host: &str, session: BrowserSession) {
        self.set_session_mem(host, session);
        self.persist_session(host).await;
    }

    /// Synchronously updates the in-memory session (disk write is separate).
    pub fn set_session_mem(&self, host: &str, session: BrowserSession) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(host.to_string(), session);
    }

    /// Synchronously clears the in-memory session.
    pub fn clear_session_mem(&self, host: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(host);
    }

    /// Persists the current in-memory session for `host` (an absent session
    /// clears the persisted row).
    pub async fn persist_session(&self, host: &str) {
        let json = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(host)
            .map_or_else(|| b"{}".to_vec(), BrowserSession::to_json);
        if let Err(e) = self.disk.save_session(host, &json).await {
            tracing::warn!(host, error = %e, "could not persist browser session");
        }
    }
}

fn tier_from_discriminant(v: u8) -> Option<ClientTier> {
    match v {
        0 => Some(ClientTier::Plain),
        1 => Some(ClientTier::BrowserProfile),
        2 => Some(ClientTier::BrowserSession),
        3 => Some(ClientTier::Solver),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(cookies: &[(&str, &str)], ua: &str) -> BrowserSession {
        BrowserSession {
            user_agent: Some(ua.to_string()),
            cookies: cookies
                .iter()
                .map(|(n, v)| ((*n).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    #[test]
    fn cookie_header_roundtrip() {
        let s = session(&[("cf_clearance", "abc"), ("x", "y")], "UA");
        assert_eq!(s.cookie_header().as_deref(), Some("cf_clearance=abc; x=y"));
        let bytes = s.to_json();
        let back = BrowserSession::from_json(&bytes).unwrap();
        assert_eq!(back, s);
        assert!(BrowserSession::from_json(b"{}").is_none_or(|s| s.cookies.is_empty()));
    }

    async fn disk() -> (tempfile::TempDir, Arc<DiskCache>) {
        let dir = tempfile::tempdir().unwrap();
        let d = Arc::new(DiskCache::open(dir.path(), 1 << 20).await.unwrap());
        (dir, d)
    }

    #[tokio::test]
    async fn sticky_tiers_persist() {
        let (_dir, d) = disk().await;
        {
            let ladder = Ladder::load(Arc::clone(&d)).await.unwrap();
            assert_eq!(
                ladder.current("x.test", RouteClass::Page),
                ClientTier::Plain
            );
            ladder
                .promote("x.test", RouteClass::Page, ClientTier::BrowserProfile)
                .await;
            assert_eq!(
                ladder.current("x.test", RouteClass::Page),
                ClientTier::BrowserProfile
            );
            assert_eq!(
                ladder.current("x.test", RouteClass::Feed),
                ClientTier::Plain,
                "stickiness is per route class"
            );
        }
        let ladder = Ladder::load(d).await.unwrap();
        assert_eq!(
            ladder.current("x.test", RouteClass::Page),
            ClientTier::BrowserProfile,
            "tier survives a reopen"
        );
    }

    #[tokio::test]
    async fn steps_down_after_streak() {
        let (_dir, d) = disk().await;
        let ladder = Ladder::load(d).await.unwrap();
        let chain = vec![
            ClientTier::Plain,
            ClientTier::BrowserProfile,
            ClientTier::BrowserSession,
        ];
        ladder
            .promote("y.test", RouteClass::Page, ClientTier::BrowserSession)
            .await;
        for _ in 0..4 {
            assert!(
                ladder
                    .record_success(
                        "y.test",
                        RouteClass::Page,
                        ClientTier::BrowserSession,
                        &chain
                    )
                    .await
                    .is_none()
            );
        }
        let stepped = ladder
            .record_success(
                "y.test",
                RouteClass::Page,
                ClientTier::BrowserSession,
                &chain,
            )
            .await;
        assert_eq!(stepped, Some(ClientTier::BrowserProfile));
        assert_eq!(
            ladder.current("y.test", RouteClass::Page),
            ClientTier::BrowserProfile
        );
    }

    #[tokio::test]
    async fn sessions_persist_and_clear() {
        let (_dir, d) = disk().await;
        {
            let ladder = Ladder::load(Arc::clone(&d)).await.unwrap();
            ladder
                .set_session("z.test", session(&[("cf_clearance", "v")], "Solver UA"))
                .await;
            let s = ladder.session("z.test").unwrap();
            assert_eq!(s.user_agent.as_deref(), Some("Solver UA"));
        }
        let ladder = Ladder::load(d).await.unwrap();
        assert_eq!(
            ladder.session("z.test").unwrap().cookies,
            vec![("cf_clearance".to_string(), "v".to_string())]
        );
        ladder.clear_session_mem("z.test");
        ladder.persist_session("z.test").await;
        assert!(ladder.session("z.test").is_none());
    }
}
