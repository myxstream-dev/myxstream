//! Pieces both link workers share.

use std::future::Future;

use myxstream_ipc::client::{
    ClientError, ConnectOptions, Connection, Endpoint, Method, NoNotifications, Reason,
    is_long_operation,
};
use myxstream_ipc::dto::system::Hello;

/// Awaits the call in `slot`, or never resolves when the slot is empty, so a
/// `select!` branch for an absent call stays idle. The caller empties the
/// slot after it resolves.
pub(crate) async fn settle<F: Future + Unpin>(slot: &mut Option<F>) -> F::Output {
    match slot.as_mut() {
        Some(call) => call.await,
        None => std::future::pending().await,
    }
}

/// Runs `M` on the link's main connection or, when its client timeout
/// exceeds 30 s, on a short-lived extra connection: install 60 s, enable 90 s, switchVersion 180 s,
/// the deck backup methods 60 s, `deck.iconPack.import` 60 s,
/// `store.restoreBackup` 60 s. The extra
/// connection says `system.hello`, carries this one call and is closed
/// after it, so the main link keeps delivering the notifications that
/// report the outcome. `plugin.package.inspect` (30 s) stays on the main
/// link (the boundary is "exceeds 30 s").
///
/// A request while the main link is disconnected fails at once with
/// `NotRunning` and is never queued.
///
/// # Errors
///
/// The client errors of [`Connection::call`]. A `Timeout` from a long
/// operation is not a failure verdict ([`is_unconfirmed`]).
pub(crate) async fn call_long<M: Method>(
    main: &Connection,
    endpoint: &Endpoint,
    params: &M::Params,
) -> Result<M::Result, ClientError> {
    if main.close_reason().is_some() {
        return Err(Reason::NotRunning.into());
    }
    if !is_long_operation(M::NAME) {
        return main.call::<M>(params).await;
    }
    let (extra, _events) = Connection::connect::<NoNotifications>(
        endpoint,
        ConnectOptions::standard().with_error_reply_logging(),
    )
    .await?;
    let _: Hello = extra.hello().await?;
    let outcome = extra.call::<M>(params).await;
    tracing::debug!(method = M::NAME, "long operation connection done");
    outcome
}

/// Whether a failed long operation's outcome is unknown rather than a
/// failure: its client timeout expired while the daemon may still be
/// working. The daemon's notifications on the main
/// link report how it ended; the GUI shows no failure for it.
#[must_use]
pub fn is_unconfirmed(error: &ClientError) -> bool {
    error.reason() == Some(Reason::Timeout)
}
