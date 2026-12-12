//! Housekeeping (`gc` jobs): prune old events and delete orphaned text and
//! cover blobs.
//!
//! Deliberately conservative: image and page blobs are referenced only from
//! inside stored HTML (invisible to SQL), so they are never auto-deleted —
//! the storage admin screen owns that decision.

use async_trait::async_trait;
use serde_json::Value;
use wf_core::Result;
use wf_core::time::Timestamp;

use crate::handler::{GcJob, JobContext, JobHandler, parse_payload};

/// Age at which an orphaned blob becomes deletable.
const ORPHAN_AGE: std::time::Duration = std::time::Duration::from_hours(168);
/// Orphans examined per run (a large cleanup completes over several runs).
const ORPHAN_BATCH: i64 = 500;

/// The `gc` handler.
pub(crate) struct GcHandler;

#[async_trait]
impl JobHandler for GcHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let _: GcJob = parse_payload(payload)?;
        let now = Timestamp::now();

        // 1. Prune old events.
        let cutoff = now.minus(cx.config.event_retention);
        let pruned = cx.store.events().prune(cutoff).await?;
        if pruned > 0 {
            tracing::debug!(events = pruned, "pruned old events");
        }

        // 2. Delete orphaned text/cover blobs (image/page blobs are only
        //    referenced from stored HTML, so they are exempt).
        let orphan_cutoff = now.minus(ORPHAN_AGE);
        let orphans = cx
            .store
            .blobs()
            .orphans(orphan_cutoff, ORPHAN_BATCH)
            .await?;
        let mut deleted = 0_u64;
        for blob in orphans {
            let deletable = blob.kind == "text" || blob.kind == "cover";
            if !deletable {
                continue;
            }
            if cx.blobs.delete(&blob.key)? {
                cx.store.blobs().delete(&blob.key).await?;
                deleted += 1;
            }
        }
        if deleted > 0 {
            tracing::debug!(blobs = deleted, "deleted orphaned blobs");
        }
        Ok(())
    }
}

/// Test hook asserting the config knob the handler reads exists.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::config::SyncConfig;
    use crate::handler::payload_to_value;

    #[test]
    fn gc_payload_is_empty_json() {
        let value = payload_to_value(&GcJob {}).unwrap();
        assert_eq!(value, serde_json::json!({}));
        let back: GcJob = serde_json::from_value(value).unwrap();
        assert_eq!(back, GcJob {});
        let cfg = SyncConfig::new();
        assert!(cfg.event_retention >= std::time::Duration::from_secs(86_400));
    }
}
