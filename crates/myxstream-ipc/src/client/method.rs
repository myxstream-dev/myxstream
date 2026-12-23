//! Typed methods and the client timeout table.
//!
//! A DTO unit describes each method once with [`Method`] (name, params DTO,
//! result DTO); the connection needs no change to call it.

use std::marker::PhantomData;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::codec::NoParams;

/// One daemon method: its wire name, params DTO and result DTO.
pub trait Method {
    /// The method name, for example `mixer.snapshot`.
    const NAME: &'static str;
    /// The params DTO. Use [`NoParams`] for a method without params.
    type Params: Serialize;
    /// The result DTO. Replies tolerate unknown members.
    type Result: DeserializeOwned;

    /// The `params` member to send: `None` omits it, which the daemon reads
    /// as `{}`. The default always sends it.
    fn wire_params(params: &Self::Params) -> Option<&Self::Params> {
        Some(params)
    }
}

/// The protocol generation this build speaks.
pub const PROTOCOL: u64 = 1;

/// What the client needs from a `system.hello` result.
///
/// The server unit owns the `Hello` DTO (`dto::system`); it implements this
/// trait so [`SystemHello`] and [`super::Connection::hello`] can check it.
pub trait HelloReply: DeserializeOwned {
    /// The `protocol` member.
    fn protocol(&self) -> u64;
}

/// `system.hello` with result DTO `H`. Sends no `params`.
#[derive(Debug)]
pub struct SystemHello<H>(PhantomData<fn() -> H>);

impl<H: HelloReply> Method for SystemHello<H> {
    const NAME: &'static str = "system.hello";
    type Params = NoParams;
    type Result = H;

    fn wire_params(_: &NoParams) -> Option<&NoParams> {
        None
    }
}

/// `system.subscribe` with params DTO `P` (`{topics}`) and result DTO `R`
/// (`SubscriptionSet`).
#[derive(Debug)]
pub struct SystemSubscribe<P, R>(PhantomData<fn() -> (P, R)>);

impl<P: Serialize, R: DeserializeOwned> Method for SystemSubscribe<P, R> {
    const NAME: &'static str = "system.subscribe";
    type Params = P;
    type Result = R;
}

/// `system.unsubscribe` with params DTO `P` and result DTO `R`.
#[derive(Debug)]
pub struct SystemUnsubscribe<P, R>(PhantomData<fn() -> (P, R)>);

impl<P: Serialize, R: DeserializeOwned> Method for SystemUnsubscribe<P, R> {
    const NAME: &'static str = "system.unsubscribe";
    type Params = P;
    type Result = R;
}

/// The connect timeout of every product client.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// The default call timeout.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The deckd peer's timeout for every call.
pub const PEER_CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// The per-method client overrides. The daemon documents own the
/// methods and the numbers; this is the one table every client uses. Each
/// client timeout sits above the method's stated server bound.
///
/// Rows whose client timeout equals the 10 s default are listed too, so the
/// table mirrors the daemon documents row for row.
const OVERRIDES: &[(&str, Duration)] = &[
    // Deck daemon methods (server bound in the comment).
    ("deck.listHotkeyPresets", Duration::from_secs(10)), // 2 s
    ("deck.listDesktopApplications", Duration::from_secs(10)), // 5 s
    ("deck.backup.exportDevice", Duration::from_secs(60)), // 50 s
    ("deck.backup.inspectDevice", Duration::from_secs(60)), // 50 s
    ("deck.backup.restoreDevice", Duration::from_secs(60)), // 50 s
    ("deck.backup.exportProfile", Duration::from_secs(60)), // 50 s
    ("deck.backup.inspectProfile", Duration::from_secs(60)), // 50 s
    ("deck.backup.importProfile", Duration::from_secs(60)), // 50 s
    ("deck.iconPack.import", Duration::from_secs(60)),   // 50 s
    ("deck.device.testControl", Duration::from_secs(10)), // 2 s per peer call, ≤ 4 s
    // Plugin methods.
    ("plugin.package.inspect", Duration::from_secs(30)), // 20 s
    ("plugin.package.install", Duration::from_secs(60)), // 50 s
    ("plugin.package.remove", Duration::from_secs(30)),  // 25 s
    ("plugin.package.installProfile", Duration::from_secs(90)), // 65 s owner admission
    ("plugin.enable", Duration::from_secs(30)),
    ("plugin.restart", Duration::from_secs(30)),
    ("plugin.disable", Duration::from_secs(30)),
    // Both daemons, server bound 45 s.
    ("store.restoreBackup", Duration::from_secs(60)),
];

/// The standard client timeout of `method`: its override, else
/// the 10 s default.
#[must_use]
pub fn method_timeout(method: &str) -> Duration {
    OVERRIDES
        .iter()
        .find_map(|(name, timeout)| (*name == method).then_some(*timeout))
        .unwrap_or(DEFAULT_CALL_TIMEOUT)
}

/// Methods whose client timeout exceeds 30 s run on a short-lived extra
/// connection in the GUI.
#[must_use]
pub fn is_long_operation(method: &str) -> bool {
    method_timeout(method) > Duration::from_secs(30)
}

/// How a client times its calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeoutPolicy {
    /// The 10 s default and the per-method table: CLI and GUI.
    Standard,
    /// One timeout for every call: the deckd peer's 2 s.
    Fixed(Duration),
}

impl TimeoutPolicy {
    /// The deckd peer's policy.
    pub const PEER: Self = Self::Fixed(PEER_CALL_TIMEOUT);

    /// The timeout of a call to `method` for this client.
    #[must_use]
    pub fn timeout_for(self, method: &str) -> Duration {
        match self {
            Self::Standard => method_timeout(method),
            Self::Fixed(timeout) => timeout,
        }
    }
}

#[cfg(test)]
mod tests;
