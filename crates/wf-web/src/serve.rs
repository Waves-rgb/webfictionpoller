//! The listener: `TCP_NODELAY` on every accepted socket, graceful shutdown.
//!
//! `axum::serve` does not set `TCP_NODELAY`; keep-alive connections then
//! stall ~41 ms whenever a response is written in multiple writes (headers
//! and body, or a chunked or SSE stream) because Nagle's algorithm waits
//! for the delayed ACK. This accept loop sets the flag on each socket
//! before handing it to hyper, which runs the axum router as a tower
//! service.
//!
//! Shutdown: when `shutdown` resolves, the accept loop stops, every live
//! connection is told to shut down gracefully (finish in-flight responses,
//! close idle keep-alives), and `serve` returns once they are done.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as ConnBuilder;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio_util::task::TaskTracker;
use wf_core::{Error, Result};


/// Serves `router` on `listener` until `shutdown` resolves, then drains
/// connections (up to a 30 s grace period) and returns.
///
/// Sets `TCP_NODELAY` on every accepted socket — the fix for the ~41 ms
/// keep-alive stall — and injects the peer address as `ConnectInfo` so
/// handlers (login throttling) can see it.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        let _ = shutdown_tx.send(true);
    });

    let tracker = TaskTracker::new();
    let conn_builder = ConnBuilder::new(TokioExecutor::new());
    let builder = Arc::new(conn_builder);

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            accepted = listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        // Transient accept errors (EMFILE, ECONNABORTED)
                        // must not kill the server; back off briefly.
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::ConnectionAborted
                                | std::io::ErrorKind::ConnectionRefused
                                | std::io::ErrorKind::Interrupted
                                | std::io::ErrorKind::OutOfMemory
                                | std::io::ErrorKind::WouldBlock
                        ) {
                            tracing::warn!(error = %err, "accept failed; backing off");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                        return Err(Error::Io(format!("accept: {err}")));
                    }
                };
                // The reason this loop exists: no Nagle, ever.
                if let Err(err) = socket.set_nodelay(true) {
                    tracing::debug!(error = %err, "set_nodelay failed");
                }
                let builder = builder.clone();
                let router = router.clone();
                let mut conn_shutdown = shutdown_rx.clone();
                tracker.spawn(async move {
                    // Inject the peer address (axum's ConnectInfo reads this
                    // extension).
                    let service =
                        TowerToHyperService::new(router.layer(axum::Extension(axum::extract::ConnectInfo(peer))));
                    let conn = builder.serve_connection_with_upgrades(TokioIo::new(socket), service);
                    tokio::pin!(conn);
                    let already_shutting = *conn_shutdown.borrow();
                    if already_shutting {
                        conn.as_mut().graceful_shutdown();
                        let _ = conn.await;
                    } else {
                        tokio::select! {
                            _ = conn_shutdown.changed() => {
                                conn.as_mut().graceful_shutdown();
                                let _ = conn.await;
                            }
                            _ = &mut conn => {}
                        }
                    }
                });
            }
        }
    }

    // Drain: wait for connections to finish (grace period 30 s).
    tracker.close();
    let drain = tokio::time::timeout(Duration::from_secs(30), tracker.wait());
    if let Err(_elapsed) = drain.await {
        tracing::warn!("drain timed out; dropping remaining connections");
    }
    Ok(())
}
