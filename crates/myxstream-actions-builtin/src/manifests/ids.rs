//! The built-in action identities that clients name when they author a
//! control themselves: the CLI's `deck key …` leaves and their native
//! validation. Action UUID literals live
//! only in this crate's manifests and handlers, so clients take them from here.

/// The package identity of every built-in action (`action.plugin`).
pub const PROVIDER: &str = "app.myxstream";

/// Mute.
pub const AUDIO_MUTE: &str = "app.myxstream.audio.mute";
/// Volume.
pub const AUDIO_VOLUME: &str = "app.myxstream.audio.volume";
/// Switch Profile.
pub const DECK_PROFILE: &str = "app.myxstream.deck.profile";
/// Set deck brightness.
pub const DECK_BRIGHTNESS: &str = "app.myxstream.deck.brightness";
/// Brightness on an encoder.
pub const DECK_BRIGHTNESS_DIAL: &str = "app.myxstream.deck.brightness-dial";
/// Set deck display power.
pub const DECK_DISPLAY: &str = "app.myxstream.deck.display";
/// Toggle a virtual deck window.
pub const DECK_VIRTUAL_TOGGLE: &str = "app.myxstream.deck.virtual-toggle";
/// Timer.
pub const DECK_TIMER: &str = "app.myxstream.deck.timer";
/// Next Page.
pub const DECK_PAGE_NEXT: &str = "app.myxstream.deck.page-next";
/// Previous Page.
pub const DECK_PAGE_PREVIOUS: &str = "app.myxstream.deck.page-previous";
/// Go To Page.
pub const DECK_PAGE_GOTO: &str = "app.myxstream.deck.page-goto";
/// Page Indicator.
pub const DECK_PAGE_INDICATOR: &str = "app.myxstream.deck.page-indicator";
/// Change page, the hidden Navigate action.
pub const DECK_NAVIGATE: &str = "app.myxstream.deck.navigate";
/// Action Wheel.
pub const DIAL_SELECTOR: &str = "app.myxstream.dial.selector";
/// Trigger.
pub const DIAL_TRIGGER: &str = "app.myxstream.dial.trigger";
/// Open application.
pub const DESKTOP_APPLICATION: &str = "app.myxstream.desktop.application";
/// System information.
pub const SYSTEM_INFO: &str = "app.myxstream.system.info";
/// AI Usage.
pub const SYSTEM_AI_USAGE: &str = "app.myxstream.system.ai-usage";
/// Media control.
pub const DESKTOP_MEDIA: &str = "app.myxstream.desktop.media";
/// Website.
pub const DESKTOP_URL: &str = "app.myxstream.desktop.url";
/// Open file.
pub const DESKTOP_FILE: &str = "app.myxstream.desktop.file";
/// Hotkey.
pub const DESKTOP_SHORTCUT: &str = "app.myxstream.desktop.shortcut";
/// Hotkey Switch.
pub const SYSTEM_HOTKEY_SWITCH: &str = "app.myxstream.system.hotkey-switch";
/// Close.
pub const SYSTEM_CLOSE: &str = "app.myxstream.system.close";
/// Text.
pub const DESKTOP_TEXT: &str = "app.myxstream.desktop.text";
/// Run command.
pub const DESKTOP_COMMAND: &str = "app.myxstream.desktop.command";
/// Multi Action.
pub const WORKFLOW_SEQUENCE: &str = "app.myxstream.workflow.sequence";
/// Multi Action Switch.
pub const WORKFLOW_SWITCH: &str = "app.myxstream.workflow.switch";
/// Delay, a Multi Action step.
pub const WORKFLOW_WAIT: &str = "app.myxstream.workflow.wait";
/// Random Action.
pub const WORKFLOW_RANDOM: &str = "app.myxstream.workflow.random";
/// Dial Stack.
pub const DIAL_BANK: &str = "app.myxstream.dial.bank";
/// Clock.
pub const CLOCKS_CLOCK: &str = "app.myxstream.clocks.clock";
/// World Clock.
pub const CLOCKS_WORLD: &str = "app.myxstream.clocks.world";
/// Clock and pages, the Neo Infobar's built-in action and the face of an
/// empty Infobar slot.
pub const INFOBAR_CLOCK: &str = "app.myxstream.infobar.clock";

#[cfg(test)]
mod tests;
