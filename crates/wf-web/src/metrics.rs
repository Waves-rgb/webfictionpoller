//! A small, self-contained Prometheus text-format registry.
//!
//! Collected series:
//! - `wfp_http_requests_total{method,route,status}` — request counter;
//! - `wfp_http_request_duration_seconds_bucket{route,le}` plus `_sum`/`_count`
//!   — latency histogram per route;
//! - `wfp_http_requests_in_flight` — currently executing requests;
//! - `wfp_sse_connections` — open Server-Sent Events streams;
//! - `wfp_jobs{state}` — durable-queue job counts (scrape-time, from the
//!   `JobControl` port when wired).
//!
//! Everything is plain atomics / `Mutex<HashMap>`; contention is negligible
//! at this scale and the registry stays testable in isolation.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use wf_store::JobState;

/// Latency buckets (seconds) for the request histogram.
pub const LATENCY_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

/// One route's histogram state.
#[derive(Debug, Default)]
struct Histogram {
    /// Cumulative counts per [`LATENCY_BUCKETS`] bucket (inclusive upper
    /// bounds, Prometheus semantics).
    buckets: [u64; 11],
    /// Sum of observed seconds.
    sum: f64,
    /// Observations.
    count: u64,
}

/// Counter label: `(method, route, status)`.
type CounterKey = (String, String, u16);

/// The registry.
#[derive(Debug, Default)]
pub struct Metrics {
    requests: Mutex<HashMap<CounterKey, u64>>,
    histograms: Mutex<HashMap<String, Histogram>>,
    in_flight: AtomicI64,
    sse_open: AtomicI64,
    /// Requests accepted since start (cheap total, kept as an atomic to
    /// avoid locking the map on every request).
    total: AtomicU64,
}

impl Metrics {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Records one finished request: label counters, route histogram.
    pub fn observe_request(&self, method: &str, route: &str, status: u16, started: Instant) {
        self.total.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = self.requests.lock() {
            *map.entry((method.to_owned(), route.to_owned(), status))
                .or_default() += 1;
        }
        let seconds = started.elapsed().as_secs_f64();
        if let Ok(mut map) = self.histograms.lock() {
            let hist = map.entry(route.to_owned()).or_default();
            for (i, bound) in LATENCY_BUCKETS.iter().enumerate() {
                if seconds <= *bound {
                    hist.buckets[i] += 1;
                }
            }
            hist.sum += seconds;
            hist.count += 1;
        }
    }

    /// One request started.
    pub fn request_started(&self) {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
    }

    /// One request finished.
    pub fn request_finished(&self) {
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
    }

    /// One SSE stream opened.
    pub fn sse_opened(&self) {
        self.sse_open.fetch_add(1, Ordering::Relaxed);
    }

    /// One SSE stream closed.
    pub fn sse_closed(&self) {
        self.sse_open.fetch_sub(1, Ordering::Relaxed);
    }

    /// Renders the Prometheus text exposition format (version 0.0.4).
    /// `job_counts` comes from [`job_counts`] at scrape time.
    #[must_use]
    pub fn render(&self, job_counts: &HashMap<JobState, i64>) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str("# HELP wfp_http_requests_total Total HTTP requests.\n");
        out.push_str("# TYPE wfp_http_requests_total counter\n");
        if let Ok(map) = self.requests.lock() {
            let mut keys: Vec<&CounterKey> = map.keys().collect();
            keys.sort();
            for (method, route, status) in keys {
                let n = map
                    .get(&(method.clone(), route.clone(), *status))
                    .unwrap_or(&0);
                let _ = writeln!(
                    out,
                    "wfp_http_requests_total{{method=\"{method}\",route=\"{route}\",status=\"{status}\"}} {n}"
                );
            }
        }
        out.push_str("# HELP wfp_http_request_duration_seconds Request latency.\n");
        out.push_str("# TYPE wfp_http_request_duration_seconds histogram\n");
        if let Ok(map) = self.histograms.lock() {
            let mut routes: Vec<&String> = map.keys().collect();
            routes.sort();
            for route in routes {
                let Some(hist) = map.get(route) else {
                    continue;
                };
                let mut cumulative = 0u64;
                for (bound, count) in LATENCY_BUCKETS.iter().zip(hist.buckets.iter()) {
                    cumulative += count;
                    let _ = writeln!(
                        out,
                        "wfp_http_request_duration_seconds_bucket{{route=\"{route}\",le=\"{bound}\"}} {cumulative}"
                    );
                }
                let _ = writeln!(
                    out,
                    "wfp_http_request_duration_seconds_bucket{{route=\"{route}\",le=\"+Inf\"}} {}",
                    hist.count
                );
                let _ = writeln!(
                    out,
                    "wfp_http_request_duration_seconds_sum{{route=\"{route}\"}} {:.6}",
                    hist.sum
                );
                let _ = writeln!(
                    out,
                    "wfp_http_request_duration_seconds_count{{route=\"{route}\"}} {}",
                    hist.count
                );
            }
        }
        out.push_str("# HELP wfp_http_requests_in_flight Requests currently executing.\n");
        out.push_str("# TYPE wfp_http_requests_in_flight gauge\n");
        let _ = writeln!(
            out,
            "wfp_http_requests_in_flight {}",
            self.in_flight.load(Ordering::Relaxed)
        );
        out.push_str("# HELP wfp_sse_connections Open Server-Sent Events streams.\n");
        out.push_str("# TYPE wfp_sse_connections gauge\n");
        let _ = writeln!(
            out,
            "wfp_sse_connections {}",
            self.sse_open.load(Ordering::Relaxed)
        );
        out.push_str("# HELP wfp_jobs Durable queue jobs by state.\n");
        out.push_str("# TYPE wfp_jobs gauge\n");
        for state in [
            JobState::Queued,
            JobState::Running,
            JobState::Done,
            JobState::Dead,
        ] {
            let n = job_counts.get(&state).copied().unwrap_or(0);
            let _ = writeln!(out, "wfp_jobs{{state=\"{}\"}} {n}", state.as_str());
        }
        out
    }
}

/// Collects job counts through the port for the `/metrics` scrape. Errors
/// collapse to an empty map (metrics scraping never fails).
pub async fn job_counts(
    jobs: &Option<Arc<dyn crate::ports::JobControl>>,
) -> HashMap<JobState, i64> {
    let Some(jobs) = jobs else {
        return HashMap::new();
    };
    let Ok(views) = jobs.list(1000).await else {
        return HashMap::new();
    };
    let mut counts: HashMap<JobState, i64> = HashMap::new();
    for job in views {
        *counts.entry(job.state).or_default() += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_counters_and_histogram() {
        let metrics = Metrics::new();
        let start = Instant::now();
        metrics.observe_request("GET", "/healthz", 200, start);
        metrics.observe_request("GET", "/healthz", 200, start);
        let text = metrics.render(&HashMap::new());
        assert!(text.contains(
            "wfp_http_requests_total{method=\"GET\",route=\"/healthz\",status=\"200\"} 2"
        ));
        assert!(text.contains("wfp_http_request_duration_seconds_count{route=\"/healthz\"} 2"));
        assert!(text.contains("le=\"+Inf\""));
        assert!(text.contains("wfp_http_requests_in_flight 0"));
        assert!(text.contains("wfp_jobs{state=\"queued\"} 0"));
    }
}
