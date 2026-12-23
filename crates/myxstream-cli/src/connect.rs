//! Daemon connections.
//!
//! One connection per daemon per invocation through the `myxstream-ipc`
//! client: connect within 2 s; the 10 s call timeout and the per-method
//! table (`ConnectOptions::standard`, `method_timeout`); no
//! `system.hello`, no subscriptions (notifications are never decoded);
//! frame limits per daemon (`Daemon::channel`: replies up to
//! `maxFrameBytes`, requests refused locally above `maxRequestBytes`); typed
//! reply decoding. Every client error becomes its error class
//! ([`CliError::from_client`]). Close the link (drop it, or
//! [`Link::close`]) before rendering.

use myxstream_core::roots::Roots;
use myxstream_ipc::client::{
    ConnectOptions, Connection, Daemon, Endpoint, Method, NoNotifications, PendingCall,
};
use serde::de::DeserializeOwned;

use crate::errors::CliError;

/// One open connection to `daemon`.
#[derive(Debug)]
pub(crate) struct Link {
    daemon: Daemon,
    connection: Connection,
}

/// Connects to `daemon`'s socket under `R`.
///
/// # Errors
///
/// `Unavailable { NotRunning }` when the socket is absent, refused or the
/// 2 s connect timeout expires (exit 3).
pub(crate) async fn connect(daemon: Daemon, roots: &Roots) -> Result<Link, CliError> {
    let endpoint = Endpoint::daemon(daemon, roots);
    let (connection, _events) =
        Connection::connect::<NoNotifications>(&endpoint, ConnectOptions::standard())
            .await
            .map_err(|error| CliError::from_client(daemon, error))?;
    tracing::debug!(?daemon, "connected");
    Ok(Link { daemon, connection })
}

impl Link {
    /// Calls `M` and waits for its decoded reply.
    ///
    /// # Errors
    ///
    /// The error class of the failure: a daemon error object, a locally
    /// refused oversized request, or the daemon being unavailable (not
    /// running, went away, timed out, or an undecodable reply).
    pub(crate) async fn call<M: Method>(&self, params: &M::Params) -> Result<M::Result, CliError> {
        self.reply(self.send::<M>(params).await?).await
    }

    /// Sends `M` without waiting for the reply, so several calls pipeline
    /// (pipelined); await the reply with [`Link::reply`].
    ///
    /// # Errors
    ///
    /// As [`Link::call`], for the send.
    pub(crate) async fn send<M: Method>(
        &self,
        params: &M::Params,
    ) -> Result<PendingCall<M::Result>, CliError> {
        self.connection
            .send::<M>(params)
            .await
            .map_err(|error| CliError::from_send(self.daemon, error))
    }

    /// Waits for a reply sent with [`Link::send`].
    ///
    /// # Errors
    ///
    /// As [`Link::call`].
    pub(crate) async fn reply<R: DeserializeOwned>(
        &self,
        pending: PendingCall<R>,
    ) -> Result<R, CliError> {
        pending
            .await
            .map_err(|error| CliError::from_client(self.daemon, error))
    }

    /// Closes the connection (before rendering).
    pub(crate) fn close(self) {
        drop(self.connection);
        tracing::debug!(daemon = ?self.daemon, "closed");
    }
}
