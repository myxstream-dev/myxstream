//! The daemon's method table: method name → typed async handler, plus the
//! `system.*` built-ins the connection actor answers itself.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::hub::{ConnectionHandle, ConnectionId, TopicSet};
use crate::codec::{
    DecodeError, EncodeError, EncodedReply, MethodName, Request, RequestId, encode_reply,
};
use crate::dto::system::Topic;
use crate::error::RpcError;
use crate::limits::FrameLimit;

/// What a daemon plugs into the server: its topic allow-list and its hooks.
/// Handler state lives in the implementing type, which every handler
/// receives as `Arc<Self>`.
///
/// Both hooks are called synchronously by a connection task and must not
/// block: they are fire-and-forget toward the engine (`try_send`).
pub trait Service: Send + Sync + 'static {
    /// The daemon's closed topic allow-list.
    type Topic: Topic;

    /// Called after every `system.subscribe` and `system.unsubscribe` with
    /// the connection's complete new set (audiod recomputes its meter watch
    /// set).
    fn subscriptions_changed(&self, connection: ConnectionId, topics: TopicSet<Self::Topic>) {
        let _ = (connection, topics);
    }

    /// Called once when a connection closes, so the daemon releases
    /// connection-scoped state (selections, owned sessions).
    /// It runs after the in-flight request, if any, has finished. Orderly
    /// server shutdown drains rather than aborting the connection task.
    fn connection_closed(&self, connection: ConnectionId) {
        let _ = connection;
    }
}

/// The encoded outcome of a handler, ready to queue.
pub(crate) type HandlerFuture =
    Pin<Box<dyn Future<Output = Result<EncodedReply, EncodeError>> + Send>>;

/// A decoded request whose handler has not started yet.
pub(crate) type Prepared<S> = Box<
    dyn FnOnce(
            Arc<S>,
            ConnectionHandle<<S as Service>::Topic>,
            RequestId,
            FrameLimit,
        ) -> HandlerFuture
        + Send,
>;

type Prepare<S> = dyn Fn(&Request) -> Result<Prepared<S>, DecodeError> + Send + Sync;

/// One registered method.
pub(crate) struct Handler<S: Service> {
    /// The method's declared maximum reply size, or `None` for
    /// `maxFrameBytes`.
    pub(crate) reply_bound: Option<usize>,
    pub(crate) prepare: Box<Prepare<S>>,
}

/// The built-in `system.*` methods.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Builtin {
    Hello,
    /// Writes every later frame of the connection in ASCII.
    AsciiFrames,
    Subscribe,
    Unsubscribe,
}

/// What a known method name resolves to.
pub(crate) enum Route<'a, S: Service> {
    Builtin(Builtin),
    Handler(&'a Handler<S>),
}

/// Why a method could not be registered.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RegistryError {
    /// The name breaks the method grammar.
    #[error("method name breaks the grammar: {0}")]
    InvalidName(String),
    /// `system.*` belongs to the server.
    #[error("the system namespace is reserved: {0}")]
    Reserved(String),
    /// The name is already registered.
    #[error("method registered twice: {0}")]
    Duplicate(String),
    /// A declared reply bound of zero.
    #[error("method has a zero reply bound: {0}")]
    ZeroReplyBound(String),
}

/// The daemon's method table.
pub struct Methods<S: Service> {
    handlers: HashMap<String, Handler<S>>,
}

impl<S: Service> fmt::Debug for Methods<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<&str> = self.handlers.keys().map(String::as_str).collect();
        names.sort_unstable();
        formatter
            .debug_struct("Methods")
            .field("methods", &names)
            .finish()
    }
}

impl<S: Service> Default for Methods<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Service> Methods<S> {
    /// An empty table; the `system.*` built-ins are always present.
    #[must_use]
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }

    /// Registers `method` with a reply bound of `maxFrameBytes`.
    ///
    /// The handler gets the daemon state, the calling connection and the
    /// params decoded strictly from the request (an absent
    /// `params` decodes as `{}`). It returns the result DTO, which must
    /// encode as a JSON object, or the error to answer.
    ///
    /// The handler runs to completion even if the client disconnects or the
    /// server begins its orderly shutdown. On
    /// shutdown no later request on that connection is admitted.
    ///
    /// # Errors
    ///
    /// Refuses a bad name, a `system.*` name and a duplicate.
    pub fn register<P, R, F, Fut>(
        &mut self,
        method: &str,
        handler: F,
    ) -> Result<&mut Self, RegistryError>
    where
        P: DeserializeOwned + Send + 'static,
        R: Serialize + Send + 'static,
        F: Fn(Arc<S>, ConnectionHandle<S::Topic>, P) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, RpcError>> + Send + 'static,
    {
        self.insert(method, None, handler)
    }

    /// Registers `method` with its declared maximum reply size
    /// in bytes; the reply reservation is topped up to it, not
    /// to `maxFrameBytes`. A larger bound than `maxFrameBytes` is clamped.
    ///
    /// # Errors
    ///
    /// As [`Methods::register`], plus a zero bound.
    pub fn register_bounded<P, R, F, Fut>(
        &mut self,
        method: &str,
        max_reply_bytes: usize,
        handler: F,
    ) -> Result<&mut Self, RegistryError>
    where
        P: DeserializeOwned + Send + 'static,
        R: Serialize + Send + 'static,
        F: Fn(Arc<S>, ConnectionHandle<S::Topic>, P) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, RpcError>> + Send + 'static,
    {
        if max_reply_bytes == 0 {
            return Err(RegistryError::ZeroReplyBound(method.to_owned()));
        }
        self.insert(method, Some(max_reply_bytes), handler)
    }

    fn insert<P, R, F, Fut>(
        &mut self,
        method: &str,
        reply_bound: Option<usize>,
        handler: F,
    ) -> Result<&mut Self, RegistryError>
    where
        P: DeserializeOwned + Send + 'static,
        R: Serialize + Send + 'static,
        F: Fn(Arc<S>, ConnectionHandle<S::Topic>, P) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, RpcError>> + Send + 'static,
    {
        if MethodName::new(method).is_none() {
            return Err(RegistryError::InvalidName(method.to_owned()));
        }
        if builtin(method).is_some() || method.starts_with("system.") {
            return Err(RegistryError::Reserved(method.to_owned()));
        }
        if self.handlers.contains_key(method) {
            return Err(RegistryError::Duplicate(method.to_owned()));
        }
        let handler = Arc::new(handler);
        let prepare = move |request: &Request| -> Result<Prepared<S>, DecodeError> {
            let params: P = request.params()?;
            // clone: the prepared call owns its handle on the handler.
            let handler = Arc::clone(&handler);
            let prepared: Prepared<S> = Box::new(move |service, connection, id, limit| {
                let call = handler(service, connection, params);
                Box::pin(async move {
                    let outcome = call.await;
                    encode_reply(&id, outcome.as_ref(), limit)
                })
            });
            Ok(prepared)
        };
        self.handlers.insert(
            method.to_owned(),
            Handler {
                reply_bound,
                prepare: Box::new(prepare),
            },
        );
        Ok(self)
    }

    /// Whether `method` is in the daemon's table, built-ins included.
    #[must_use]
    pub(crate) fn is_known(&self, method: &MethodName) -> bool {
        builtin(method.as_str()).is_some() || self.handlers.contains_key(method.as_str())
    }

    pub(crate) fn route(&self, method: &MethodName) -> Option<Route<'_, S>> {
        builtin(method.as_str())
            .map(Route::Builtin)
            .or_else(|| self.handlers.get(method.as_str()).map(Route::Handler))
    }
}

fn builtin(method: &str) -> Option<Builtin> {
    match method {
        "system.hello" => Some(Builtin::Hello),
        "system.asciiFrames" => Some(Builtin::AsciiFrames),
        "system.subscribe" => Some(Builtin::Subscribe),
        "system.unsubscribe" => Some(Builtin::Unsubscribe),
        _ => None,
    }
}
