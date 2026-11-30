//! The signals that ask the process to stop.

use std::future::pending;

use tokio::signal;

/// Resolves when the process receives Ctrl+C or, on Unix, `SIGTERM`.
///
/// Pass it to [`Serve::with_graceful_shutdown`](crate::Serve::with_graceful_shutdown).
///
/// If a signal handler cannot be installed, the error is logged and that signal is ignored.
pub async fn shutdown_signal() {
    let interrupt = async {
        if let Err(error) = signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl+C");
            pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("shutdown signal received");
}
