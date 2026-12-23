//! The inspector helper channel's closed message set: the GUI → helper
//! requests, the helper → GUI notifications, and the helper's error sites.
//!
//! The channel is symmetric ([`crate::client::Peer`]): the usual framing with
//! 2 MiB limits both ways, independent request-id spaces, client
//! notifications allowed, no `system` namespace and no topics.
//!
//! The page's registration value crosses this owned channel. It is redacted
//! in diagnostics and excluded from argv and the environment.

use serde::{Deserialize, Serialize};

use crate::client::Method;
use crate::codec::{DecodeError, MethodName, NoParams, Payload, Request};
use crate::dto::deck::common::{NonEmptyExternalText, SlotKind, SlotRefInput};
use crate::dto::plugin::inspector::{
    InspectorContext, InspectorSession, MAX_INSPECTOR_PATH_BYTES, PageUrl, Registration,
};
use crate::dto::plugin::values::{Checked, Rules, rule};
use crate::error::{Reason, RpcError, ToRpc};
use crate::text::fixed_text_set;
use crate::types::{
    ActionUuid, ClientPath, Controller, Count, ExternalText, Int, JsonObject, PackageId,
    SafeRelPath, Text, ValueError, non_null, rules,
};

fixed_text_set! {
    /// The helper's per-site texts. None names a path or a plugin value.
    pub enum HelperText {
        /// The helper refuses a disallowed content root.
        ContentRootNotAllowed => "The inspector content root is not allowed.",
        /// The helper is already open.
        AlreadyOpen => "The inspector is already open.",
        /// No session is open. This covers requests before an accepted open,
        /// after a refused open, and after close.
        NotOpen => "The inspector is not open.",
        /// The helper session has closed permanently.
        Closed => "The inspector session is closed.",
    }
}

impl HelperText {
    /// Every helper text.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        Self::ALL
    }

    /// The site of the text.
    #[must_use]
    pub const fn site(self) -> &'static str {
        match self {
            Self::ContentRootNotAllowed => "H-ROOT",
            Self::AlreadyOpen => "H-OPEN",
            Self::NotOpen => "H-NOT-OPEN",
            Self::Closed => "H-CLOSED",
        }
    }
}

/// The helper refuses a content root outside `D/plugins`, a symlink, or a
/// directory that breaks the installed-folder rules.
#[must_use]
pub fn content_root_not_allowed() -> RpcError {
    RpcError::refused(HelperText::ContentRootNotAllowed)
}

/// The helper refuses a second `inspector.open`.
#[must_use]
pub fn already_open() -> RpcError {
    RpcError::invalid_state(HelperText::AlreadyOpen)
}

/// `inspector.status`, `inspector.chrome`, `inspector.drain` and
/// `inspector.replace` require an open session.
#[must_use]
pub fn not_open() -> RpcError {
    RpcError::invalid_state(HelperText::NotOpen)
}

/// The helper refuses `inspector.open` after `inspector.close`, even when
/// no session was open before the close.
#[must_use]
pub fn session_closed() -> RpcError {
    RpcError::invalid_state(HelperText::Closed)
}

/// The 1-based page of the inspected control (pages are 1…256 per profile).
pub type PageNumber = Int<1, 256>;

/// The deckd `InspectorSession` minus `sessionId` and
/// `installationId`, plus the control's page: what `inspector.open` hands
/// the helper. It arrives in a request, so unknown members (including those
/// two) are refused.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelperSessionFields {
    /// The package's manifest `UUID`.
    pub package_id: PackageId,
    /// Window header: the package badge.
    pub package_name: NonEmptyExternalText<128>,
    /// The inspected action.
    pub action_uuid: ActionUuid,
    /// Window header and title: the action name.
    pub action_name: NonEmptyExternalText<128>,
    /// The page's `inActionInfo.context`.
    pub context: InspectorContext,
    /// The SDK endpoint and per-open page registration.
    pub registration: Registration,
    /// The inspected control.
    pub slot: SlotRefInput,
    /// The control's page, for the header (`Page N · Key N`).
    pub page: PageNumber,
    /// The control's controller (`Keypad` for a key, `Encoder` for a dial).
    pub controller: Controller,
    /// The effective PI path inside the content root (≤ 512 bytes).
    pub inspector_path: SafeRelPath<MAX_INSPECTOR_PATH_BYTES>,
    /// The installed plugin folder under `D/plugins/`.
    pub content_root: ClientPath,
    /// The page's `inInfo` object.
    pub info: JsonObject,
    /// The page's `inActionInfo` object.
    pub action_info: JsonObject,
}

impl Rules for HelperSessionFields {
    fn check(&self) -> Result<(), Reason> {
        let expected = match self.slot.kind {
            SlotKind::Key => Controller::Keypad,
            SlotKind::Dial => Controller::Encoder,
            SlotKind::Infobar => Controller::Neo,
        };
        rule(self.controller == expected, Reason::BadFormat)
    }
}

impl HelperSessionFields {
    /// The helper's copy of a deckd session: every member except
    /// `sessionId` and `installationId`, plus the control's `page`, which the
    /// GUI knows from its authoring view.
    ///
    /// # Errors
    ///
    /// None in practice: the deckd session already satisfies the same
    /// controller rule. The error is the rule's reason.
    pub fn from_session(
        session: InspectorSession,
        page: PageNumber,
    ) -> Result<HelperSession, ValueError> {
        let fields = session.into_inner();
        Checked::new(Self {
            package_id: fields.package_id,
            package_name: fields.package_name,
            action_uuid: fields.action_uuid,
            action_name: fields.action_name,
            context: fields.context,
            registration: fields.registration,
            slot: fields.slot.into(),
            page,
            controller: fields.controller,
            inspector_path: fields.inspector_path,
            content_root: fields.content_root,
            info: fields.info,
            action_info: fields.action_info,
        })
    }
}

/// `HelperSessionFields` whose controller matches the slot's kind.
pub type HelperSession = Checked<HelperSessionFields>;

/// The window's default logical size, in window-logical pixels.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalSize {
    /// Width, 1…760.
    pub width: Int<1, 760>,
    /// Height, 1…820.
    pub height: Int<1, 820>,
}

/// The version of the fixed token-to-CSS template.
pub const THEME_TEMPLATE_VERSION: u16 = 2;

/// One opaque sRGB colour passed to the helper. Alpha is deliberately not
/// accepted: the page and native chrome templates use only opaque skin roles.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThemeColor {
    pub red: Int<0, 255>,
    pub green: Int<0, 255>,
    pub blue: Int<0, 255>,
}

/// Skin values consumed by the helper's versioned CSS templates. These are
/// look properties only; no page layout value is present.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectorTokens {
    pub template_version: Int<1, 65_535>,
    pub background: ThemeColor,
    pub surface: ThemeColor,
    pub accent: ThemeColor,
    pub on_accent: ThemeColor,
    pub text: ThemeColor,
    pub text_secondary: ThemeColor,
    pub border: ThemeColor,
    pub focus: ThemeColor,
    pub destructive: ThemeColor,
    /// The resolved product family. CSS generation quotes and escapes it.
    pub font_family: Text<128, { rules::NON_EMPTY }>,
    pub body_px: Int<1, 128>,
    pub caption_px: Int<1, 128>,
    pub radius_px: Int<0, 128>,
    pub spacing_px: Int<0, 128>,
}

/// Whether the page receives the user stylesheet. The GUI
/// chooses `Fallback` from its per-plugin-version cache; native chrome is
/// skinned either way.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PageTheme {
    /// Apply the user stylesheet generated from the tokens.
    Themed,
    /// The plugin's own styling: no user stylesheet.
    Fallback,
}

/// `inspector.open` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenParams {
    /// The session minus its handle and installation.
    pub session: HelperSession,
    /// The window's logical size.
    pub logical_size: LogicalSize,
    /// The desktop seam owns resizing when true. Otherwise GTK requests it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub desktop_resize: bool,
    /// Native chrome and page look tokens, in resolved logical pixels
    /// (GTK applies the monitor scale itself). Absent when the GUI has no
    /// usable skin values: the chrome keeps the GTK theme and the page its
    /// own styling.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub tokens: Option<InspectorTokens>,
    /// The page stylesheet mode the GUI's fallback cache selected.
    pub page_theme: PageTheme,
}

/// `inspector.chrome`: a new skin for the native chrome and, live, for the
/// page's user stylesheet (added, replaced or removed; never a reload).
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChromeParams {
    /// As [`OpenParams::tokens`].
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub tokens: Option<InspectorTokens>,
    /// As [`OpenParams::page_theme`].
    pub page_theme: PageTheme,
}

/// The native status strip's state.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusState {
    /// `Loading Property Inspector…`.
    Loading,
    /// `Connected · N messages · M blocked`.
    Connected,
    /// `Property Inspector host unavailable` with Retry and Close.
    Unavailable,
}

/// The saturating blocked-request count, 0…1,000,000.
pub type BlockedCount = Int<0, 1_000_000>;

/// `inspector.status` params: the complete GUI-owned status.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusParams {
    /// The strip's state.
    pub state: StatusState,
    /// Page messages accepted by deckd.
    pub messages: Count,
    /// Requests the helper blocked.
    pub blocked: BlockedCount,
}

/// `inspector.focus` direction.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusState {
    /// Present and raise the helper window.
    In,
    /// An explicit no-op.
    Out,
}

/// `inspector.focus` params.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FocusParams {
    /// The direction.
    pub state: FocusState,
}

/// The `{}` result of every helper request and the params of the
/// member-less notifications. Received objects may carry unknown members.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Empty {}

/// `inspector.loadFailed` params. The GUI logs `reason` at debug level
/// and never displays it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LoadFailedParams {
    /// Why the main document did not load.
    pub reason: ExternalText<256>,
}

/// `inspector.openUrl` notification.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenUrlParams {
    /// A browser navigation or pop-up destination.
    pub url: PageUrl,
}

/// `inspector.blocked` params.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BlockedParams {
    /// The cumulative, saturating count.
    pub count: BlockedCount,
}

/// A window height in logical pixels, bounded by the toolkit's signed dimension.
pub type ContentHeight = Int<1, 2_147_483_647>;

/// `inspector.contentHeight` params.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ContentHeightParams {
    /// The requested window height, including the host strip.
    pub height: ContentHeight,
}

/// What became of a themed page (readability fallback).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeOutcome {
    /// The post-load readability check passed; the page stays themed.
    Themed,
    /// The readability check failed: the stylesheet was removed from the
    /// live page. The GUI caches fallback for this plugin version and skin.
    Unreadable,
}

/// `inspector.themeOutcome` params.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThemeOutcomeParams {
    /// The outcome.
    pub outcome: ThemeOutcome,
}

/// Defines one GUI → helper request marker.
macro_rules! helper_method {
    ($(#[$meta:meta])* $marker:ident, $name:literal, NoParams) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl Method for $marker {
            const NAME: &'static str = $name;
            type Params = NoParams;
            type Result = Empty;

            fn wire_params(_params: &NoParams) -> Option<&NoParams> {
                None
            }
        }
    };
    ($(#[$meta:meta])* $marker:ident, $name:literal, $params:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl Method for $marker {
            const NAME: &'static str = $name;
            type Params = $params;
            type Result = Empty;
        }
    };
}

helper_method!(
    /// `inspector.open`: create the window and load the installed page.
    Open,
    "inspector.open",
    OpenParams
);
helper_method!(
    /// `inspector.replace`: load a different page in the open window.
    Replace,
    "inspector.replace",
    OpenParams
);
helper_method!(
    /// `inspector.drain`: finish the old page's WebSocket writes.
    Drain,
    "inspector.drain",
    NoParams
);
helper_method!(
    /// `inspector.chrome`: refresh look tokens after a skin change.
    Chrome,
    "inspector.chrome",
    ChromeParams
);
helper_method!(
    /// `inspector.status`: draw the native status strip.
    Status,
    "inspector.status",
    StatusParams
);
helper_method!(
    /// `inspector.close`: close the page and window; idempotent.
    Close,
    "inspector.close",
    NoParams
);
helper_method!(
    /// `inspector.focus`: present the window (`in`) or nothing (`out`).
    Focus,
    "inspector.focus",
    FocusParams
);

/// Every GUI → helper method.
pub const METHODS: [&str; 7] = [
    Open::NAME,
    Replace::NAME,
    Drain::NAME,
    Status::NAME,
    Close::NAME,
    Focus::NAME,
    Chrome::NAME,
];

/// Every helper → GUI notification.
pub const NOTIFICATIONS: [&str; 9] = [
    "inspector.ready",
    "inspector.loaded",
    "inspector.loadFailed",
    "inspector.openUrl",
    "inspector.closeRequested",
    "inspector.retryRequested",
    "inspector.blocked",
    "inspector.themeOutcome",
    "inspector.contentHeight",
];

/// Whether `method` is a GUI → helper request: the helper's method table.
#[must_use]
pub fn is_gui_request(method: &MethodName) -> bool {
    METHODS.contains(&method.as_str())
}

/// The GUI never receives requests from the helper: its method
/// table is empty, so every helper request is `-32601`.
#[must_use]
pub const fn is_helper_request(_method: &MethodName) -> bool {
    false
}

/// One admitted GUI → helper request, decoded.
#[derive(Clone, Debug, PartialEq)]
pub enum GuiRequest {
    /// `inspector.open` (boxed: the session is much larger than the
    /// other params).
    Open(Box<OpenParams>),
    /// `inspector.replace`.
    Replace(Box<OpenParams>),
    /// `inspector.drain`.
    Drain,
    /// `inspector.status`.
    Status(StatusParams),
    /// `inspector.close`.
    Close,
    /// `inspector.focus`.
    Focus(FocusParams),
    /// `inspector.chrome`.
    Chrome(Box<ChromeParams>),
}

impl GuiRequest {
    /// Decodes an admitted request's params into its DTO.
    ///
    /// # Errors
    ///
    /// `-32602 invalid_params` for params that do not decode, or
    /// `-32601` for a method outside [`METHODS`] (the peer's table
    /// normally refuses it first).
    pub fn decode(request: &Request) -> Result<Self, RpcError> {
        let invalid = |error: DecodeError| error.to_rpc();
        match request.method().as_str() {
            "inspector.open" => request
                .params()
                .map(|params| Self::Open(Box::new(params)))
                .map_err(invalid),
            "inspector.replace" => request
                .params()
                .map(Box::new)
                .map(Self::Replace)
                .map_err(invalid),
            "inspector.drain" => request
                .params::<NoParams>()
                .map(|NoParams {}| Self::Drain)
                .map_err(invalid),
            "inspector.status" => request.params().map(Self::Status).map_err(invalid),
            "inspector.close" => request
                .params::<NoParams>()
                .map(|NoParams {}| Self::Close)
                .map_err(invalid),
            "inspector.focus" => request.params().map(Self::Focus).map_err(invalid),
            "inspector.chrome" => request
                .params()
                .map(Box::new)
                .map(Self::Chrome)
                .map_err(invalid),
            _ => Err(RpcError::method_not_found(request.method())),
        }
    }
}

/// One helper → GUI notification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HelperNotification {
    /// `inspector.ready`: GTK/WebKit initialised; no window yet.
    Ready,
    /// `inspector.loaded`: the main document loaded.
    Loaded,
    /// `inspector.loadFailed`.
    LoadFailed(LoadFailedParams),
    /// `inspector.openUrl`: open a browser navigation through deckd.
    OpenUrl(OpenUrlParams),
    /// `inspector.closeRequested`: Close, or C/Escape that `WebKit` did not
    /// consume.
    CloseRequested,
    /// `inspector.retryRequested`: Retry in the unavailable chrome.
    RetryRequested,
    /// `inspector.blocked`: the cumulative blocked count.
    Blocked(BlockedParams),
    /// `inspector.themeOutcome`: the themed page's fallback outcome.
    ThemeOutcome(ThemeOutcomeParams),
    /// `inspector.contentHeight`: the latest measured window height.
    ContentHeight(ContentHeightParams),
}

impl HelperNotification {
    /// The notification method name.
    #[must_use]
    pub const fn method(&self) -> &'static str {
        match self {
            Self::Ready => "inspector.ready",
            Self::Loaded => "inspector.loaded",
            Self::LoadFailed(_) => "inspector.loadFailed",
            Self::OpenUrl(_) => "inspector.openUrl",
            Self::CloseRequested => "inspector.closeRequested",
            Self::RetryRequested => "inspector.retryRequested",
            Self::Blocked(_) => "inspector.blocked",
            Self::ThemeOutcome(_) => "inspector.themeOutcome",
            Self::ContentHeight(_) => "inspector.contentHeight",
        }
    }

    /// Decodes a received notification. Unknown members are tolerated.
    ///
    /// # Errors
    ///
    /// Returns `Ok(None)` for a method this build does not know, which the
    /// GUI ignores, and the first violation of a known one.
    pub fn decode(method: &MethodName, params: &Payload) -> Result<Option<Self>, DecodeError> {
        let notification = match method.as_str() {
            "inspector.ready" => params.decode::<Empty>().map(|Empty {}| Self::Ready)?,
            "inspector.loaded" => params.decode::<Empty>().map(|Empty {}| Self::Loaded)?,
            "inspector.loadFailed" => Self::LoadFailed(params.decode()?),
            "inspector.openUrl" => Self::OpenUrl(params.decode()?),
            "inspector.closeRequested" => params
                .decode::<Empty>()
                .map(|Empty {}| Self::CloseRequested)?,
            "inspector.retryRequested" => params
                .decode::<Empty>()
                .map(|Empty {}| Self::RetryRequested)?,
            "inspector.blocked" => Self::Blocked(params.decode()?),
            "inspector.themeOutcome" => Self::ThemeOutcome(params.decode()?),
            "inspector.contentHeight" => Self::ContentHeight(params.decode()?),
            _ => return Ok(None),
        };
        Ok(Some(notification))
    }
}

/// Serialises the params object of a [`HelperNotification`].
impl Serialize for HelperNotification {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Ready | Self::Loaded | Self::CloseRequested | Self::RetryRequested => {
                Empty {}.serialize(serializer)
            }
            Self::LoadFailed(params) => params.serialize(serializer),
            Self::OpenUrl(params) => params.serialize(serializer),
            Self::Blocked(params) => params.serialize(serializer),
            Self::ThemeOutcome(params) => params.serialize(serializer),
            Self::ContentHeight(params) => params.serialize(serializer),
        }
    }
}

#[cfg(test)]
mod tests;
