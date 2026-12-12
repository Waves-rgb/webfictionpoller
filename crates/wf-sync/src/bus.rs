//! The in-process event bus.
//!
//! [`EventBus::publish`] is the one sanctioned way to record a domain event:
//! it appends to the `events` table (which assigns the SSE-replayable `id`)
//! and then broadcasts on an in-process channel. Publishes are serialised so
//! that broadcast order equals sequence order.
//!
//! [`EventBus::subscribe`] returns a [`Stream`](futures::Stream) of
//! [`wf_core::events::Event`] that first replays everything after the given
//! sequence from the table, then follows the live broadcast. A subscriber
//! that falls behind the broadcast buffer (a slow Server-Sent Events client,
//! a paused task) catches up from the table instead of losing events, and
//! overlapping deliveries are de-duplicated by sequence number. The stream
//! ends when the bus is dropped or the optional cancellation token fires.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::Stream;
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use wf_core::Result;
use wf_core::events::Event;
use wf_core::time::Timestamp;
use wf_store::Store;

/// How many events one table query returns during a replay.
const REPLAY_PAGE: i64 = 200;
/// Same, as the page-length comparison type.
const REPLAY_PAGE_USIZE: usize = 200;
/// Buffer of the per-subscriber channel. A consumer slower than this makes
/// the broadcast fall behind, which triggers a table catch-up.
const SUBSCRIBER_BUFFER: usize = 64;

/// Records and broadcasts domain events.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    tx: broadcast::Sender<Event>,
    /// Serialises publish so broadcast order equals sequence order.
    publish_lock: Mutex<()>,
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus").finish_non_exhaustive()
    }
}

impl EventBus {
    /// Builds a bus over `store`; the store provides the `events` table the
    /// bus appends to and replays from.
    #[must_use]
    pub fn new(store: Store, capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self {
            inner: Arc::new(Inner {
                store,
                tx,
                publish_lock: Mutex::new(()),
            }),
        }
    }

    /// Appends `event` to the `events` table and broadcasts it. Returns the
    /// event with its assigned sequence number.
    ///
    /// [`wf_core::events::Event::new`] leaves `seq` at zero; this method is
    /// what turns it into a real, replayable id.
    pub async fn publish(&self, mut event: Event) -> Result<Event> {
        let _guard = self.inner.publish_lock.lock().await;
        event.at = Timestamp::now();
        let seq = self.inner.store.events().append(&event).await?;
        event.seq = seq;
        // Sending with no subscribers is not an error for us.
        let _ = self.inner.tx.send(event.clone());
        Ok(event)
    }

    /// Broadcasts `event` to live subscribers without recording it: for
    /// routine news that is worth hearing live but not keeping (a poll that
    /// found nothing, a job queued or finished). A signal costs no write and
    /// never reaches the activity log or a replay; its `seq` stays 0, which
    /// is how a subscriber tells a signal from a recorded event.
    pub fn signal(&self, mut event: Event) {
        event.seq = 0;
        event.at = Timestamp::now();
        // Sending with no subscribers is not an error for us.
        let _ = self.inner.tx.send(event);
    }

    /// The stream of events after `after_seq` (inclusive replay). Runs until
    /// the bus is dropped or the stream is dropped.
    #[must_use]
    pub fn subscribe(&self, after_seq: i64) -> EventStream {
        self.subscribe_with(after_seq, CancellationToken::new())
    }

    /// Like [`EventBus::subscribe`], but the stream also ends when `token`
    /// is cancelled (shutdown).
    #[must_use]
    pub fn subscribe_with(&self, after_seq: i64, token: CancellationToken) -> EventStream {
        let (out_tx, out_rx) = mpsc::channel::<Event>(SUBSCRIBER_BUFFER);
        let inner = Arc::downgrade(&self.inner);
        // Subscribed here, before the call returns: everything broadcast
        // after this point reaches the stream. A signal is never recorded,
        // so a subscriber that came late could not recover it by replay.
        let rx = self.inner.tx.subscribe();
        tokio::spawn(async move {
            drive(inner, after_seq, token, out_tx, rx).await;
        });
        EventStream { rx: out_rx }
    }
}

/// Replays the table from `after_seq` into `out` until it catches up with
/// the head. Returns `false` when the subscriber went away or shutdown fired.
async fn replay(
    inner: &Inner,
    after_seq: &mut i64,
    out: &mpsc::Sender<Event>,
    token: &CancellationToken,
) -> bool {
    loop {
        if token.is_cancelled() {
            return false;
        }
        let page = match inner.store.events().after(*after_seq, REPLAY_PAGE).await {
            Ok(page) => page,
            Err(e) => {
                // A transient storage failure must not kill the subscriber:
                // log and fall through to the live broadcast, which will
                // re-trigger a replay on the next lag.
                tracing::warn!(error = %e, last_seq = *after_seq, "event replay failed");
                return true;
            }
        };
        if page.is_empty() {
            return true;
        }
        let short_page = page.len() < REPLAY_PAGE_USIZE;
        for record in page {
            *after_seq = record.seq;
            let event = Event {
                seq: record.seq,
                at: record.at,
                kind: record.kind,
                work_id: record.work_id,
                source_id: record.source_id,
                chapter_id: record.chapter_id,
                data: record.data,
            };
            if out.send(event).await.is_err() {
                return false; // subscriber dropped
            }
        }
        // Short page: we have caught up with the head.
        if short_page {
            return true;
        }
    }
}

/// How often the driver checks whether the bus is still alive (a dropped bus
/// ends every stream that subscribes to it).
const LIVENESS_TICK: std::time::Duration = std::time::Duration::from_secs(1);

/// Drives one subscriber: replay the gap, then follow the live broadcast,
/// re-replaying from the table whenever the broadcast reports a lag. The
/// driver holds the bus only weakly, so dropping the bus ends the stream.
///
/// `rx` was subscribed before the driver was spawned, so nothing published
/// after the subscription can fall into the gap between replay and live.
async fn drive(
    inner: std::sync::Weak<Inner>,
    mut after_seq: i64,
    token: CancellationToken,
    out: mpsc::Sender<Event>,
    mut rx: broadcast::Receiver<Event>,
) {
    let Some(bus) = inner.upgrade() else {
        return;
    };
    if !replay(&bus, &mut after_seq, &out, &token).await {
        return;
    }
    drop(bus);
    loop {
        let received = tokio::select! {
            received = rx.recv() => received,
            () = token.cancelled() => return,
            () = tokio::time::sleep(LIVENESS_TICK) => {
                if inner.upgrade().is_none() {
                    // The bus is gone; nothing more can be published.
                    return;
                }
                continue;
            }
        };
        match received {
            Ok(event) => {
                // A signal was never recorded, so it has no sequence number
                // and cannot be a duplicate of the replay.
                if event.seq == 0 {
                    if out.send(event).await.is_err() {
                        return;
                    }
                } else if event.seq > after_seq {
                    after_seq = event.seq;
                    if out.send(event).await.is_err() {
                        return;
                    }
                }
                // else: a duplicate the replay already delivered.
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(skipped, last_seq = after_seq, "event bus lag; catching up");
                let Some(bus) = inner.upgrade() else {
                    return;
                };
                if !replay(&bus, &mut after_seq, &out, &token).await {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Closed) => {
                // All senders are gone: drain the final events, then finish.
                if let Some(bus) = inner.upgrade() {
                    let _ = replay(&bus, &mut after_seq, &out, &token).await;
                }
                return;
            }
        }
    }
}

/// A stream of events, as produced by [`EventBus::subscribe`].
pub struct EventStream {
    rx: mpsc::Receiver<Event>,
}

impl Stream for EventStream {
    type Item = Event;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl EventStream {
    /// Collects every currently available event (drives the stream to the
    /// head without waiting for future publications).
    pub fn drain_available(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            out.push(event);
        }
        out
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use serde_json::json;
    use wf_core::events::EventKind;

    /// Opens a migrated temp store and a bus over it.
    async fn bus_with(capacity: usize) -> (EventBus, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("bus.db")).await.unwrap();
        store.migrate().await.unwrap();
        (EventBus::new(store, capacity), dir)
    }

    fn event(kind: EventKind, n: i64) -> Event {
        let mut e = Event::new(kind, json!({ "n": n }));
        e.at = Timestamp::from_millis(1_000 + n);
        e
    }

    #[tokio::test]
    async fn publish_assigns_sequence_numbers() {
        let (bus, _dir) = bus_with(16).await;
        let a = bus
            .publish(event(EventKind::SourcePolled, 1))
            .await
            .unwrap();
        let b = bus
            .publish(event(EventKind::SourcePolled, 2))
            .await
            .unwrap();
        assert_eq!(a.seq, 1);
        assert_eq!(b.seq, 2);
        // The bus stamps the recording time, whatever the caller set.
        assert!(a.at > Timestamp::from_millis(1_001));
    }

    #[tokio::test]
    async fn subscribe_replays_then_follows_live() {
        let (bus, _dir) = bus_with(16).await;
        for n in 1..=3 {
            bus.publish(event(EventKind::SourcePolled, n))
                .await
                .unwrap();
        }
        let mut stream = bus.subscribe(0);
        let mut replayed = Vec::new();
        for _ in 0..3 {
            let e = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .expect("replayed event")
                .expect("stream alive");
            replayed.push(e.seq);
        }
        assert_eq!(replayed, vec![1, 2, 3], "gap replayed from the table");
        // Live events arrive on the same stream.
        bus.publish(event(EventKind::SourcePolled, 4))
            .await
            .unwrap();
        let live = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .expect("live event")
            .unwrap();
        assert_eq!(live.seq, 4);
    }

    #[tokio::test]
    async fn subscribe_from_the_middle_replays_only_the_gap() {
        let (bus, _dir) = bus_with(16).await;
        for n in 1..=4 {
            bus.publish(event(EventKind::JobChanged, n)).await.unwrap();
        }
        let mut stream = bus.subscribe(2);
        let got = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            stream.by_ref().take(2).collect::<Vec<_>>(),
        )
        .await
        .expect("events")
        .into_iter()
        .map(|e| e.seq)
        .collect::<Vec<_>>();
        assert_eq!(got, vec![3, 4]);
    }

    #[tokio::test]
    async fn lagging_subscriber_catches_up_from_the_table() {
        // Broadcast capacity 2: publishing 12 events while the stream is
        // unread forces a lag; the subscriber must still see all 12, in
        // order, exactly once.
        let (bus, _dir) = bus_with(2).await;
        let mut stream = bus.subscribe(0);
        // Give the driver task a moment to subscribe to the broadcast.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        for n in 1..=12 {
            bus.publish(event(EventKind::ChaptersAdded, n))
                .await
                .unwrap();
        }
        let mut got = Vec::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while got.len() < 12 {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let e = tokio::time::timeout(remaining, stream.next())
                .await
                .expect("timed out waiting for events")
                .expect("stream ended early");
            got.push(e.seq);
        }
        let expected: Vec<i64> = (1..=12).collect();
        assert_eq!(got, expected, "no loss, no duplicates");
    }

    #[tokio::test]
    async fn stream_ends_when_token_cancels() {
        let (bus, _dir) = bus_with(16).await;
        let token = CancellationToken::new();
        let mut stream = bus.subscribe_with(0, token.clone());
        token.cancel();
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await;
        assert!(matches!(result, Ok(None)), "stream ends on cancellation");
    }

    #[tokio::test]
    async fn stream_ends_when_bus_drops() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("bus.db")).await.unwrap();
        store.migrate().await.unwrap();
        let mut stream = {
            let bus = EventBus::new(store, 16);
            bus.subscribe(0)
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await;
        assert!(matches!(result, Ok(None)), "stream ends when the bus drops");
    }

    #[tokio::test]
    async fn publish_without_subscribers_is_fine() {
        let (bus, _dir) = bus_with(16).await;
        bus.publish(event(EventKind::SyncChanged, 1)).await.unwrap();
        // And a later subscriber replays it.
        let mut stream = bus.subscribe(0);
        let e = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .expect("event")
            .unwrap();
        assert_eq!(e.seq, 1);
    }
}
