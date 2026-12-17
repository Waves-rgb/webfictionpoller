//! The store test suite. Runs on a temporary SQLite file by default; the same
//! suite runs against Postgres when `WFP_TEST_PG` is set to a URL
//! (`postgres://wfp:wfp@127.0.0.1:55433/wfp_test`).

mod admin_queries;
mod bench;
mod carried_last_change;
mod chapters_progress;
mod common;
mod dropped;
mod jobs_events;
mod library_pagination;
mod misc;
mod parity;
mod works_sources;
