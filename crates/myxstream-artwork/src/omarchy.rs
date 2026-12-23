//! Omarchy theme inputs and the one skin source (the only skin
//! implementation; platform names appear only here).
//!
//! Nothing here writes a theme file.
//!
//! [`OmarchySkinSource`] owns the poll cadence for the GUI and deckd: a 1 s
//! tick that `stat`s every input and re-reads only on a changed stamp, and
//! the compositor rounding re-queried at most every 5 s. A change is yielded
//! only when the snapshot differs.

use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_core::Stream;
use myxstream_core::roots::EnvMap;
use myxstream_core::skin::omarchy::OmarchySkin;
use myxstream_core::skin::source::{
    CornerRounding, RoundingQuery, SkinChanges, SkinSnapshot, SkinSource, Ticker, Ticks,
};
use myxstream_core::skin::{LogoColours, SkinInput, Tokens, WindowGrounds, WindowOpacityMode};

use crate::theme::{
    DeckArt, DeckTheme, FileProbe, FileStamp, FixedSkinSource, FollowArt, ThemeWall,
};
use crate::{ArtworkPalette, KeyPalette};

/// The theme poll interval, shared by the GUI and deckd.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The compositor rounding is re-queried at most this often.
pub const ROUNDING_INTERVAL: Duration = Duration::from_secs(5);

/// [`ROUNDING_INTERVAL`] counted in poll ticks: time is handed in as ticks,
/// so the fifth tick re-queries.
const ROUNDING_TICKS: u64 = ROUNDING_INTERVAL.as_secs() / POLL_INTERVAL.as_secs();

/// Largest theme input read (`colors.toml`, `theme.name`, `shell.toml`).
///
/// Omarchy's files are about a kilobyte; a larger file is treated as
/// unreadable, so its defaults apply.
pub const MAX_THEME_FILE_BYTES: usize = 1024 * 1024;

/// Longest deck theme slug.
const MAX_DECK_SLUG_CHARS: usize = 64;

/// The GUI's theme name when `theme.name` is missing, unreadable or
/// normalises to nothing.
pub const DEFAULT_GUI_THEME: &str = "tokyo-night";

impl KeyPalette {
    /// Parses already-read theme text and applies the exact deck-key fallback chain.
    #[must_use]
    pub fn from_theme_text(colors_toml: Option<&str>) -> Self {
        let mapped = OmarchySkin::map(&SkinInput {
            colors_toml,
            theme_shell_toml: None,
            user_shell_toml: None,
            corner_radius: 0,
        });
        Self::from_tokens(mapped.deck.keys, OmarchySkin::deck_key_fallbacks())
    }
}

/// The Omarchy theme input paths for one user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OmarchyThemeFiles {
    colors: PathBuf,
    name: PathBuf,
    theme_shell: PathBuf,
    user_shell: PathBuf,
    omarchy_state: PathBuf,
    opacity_state: PathBuf,
    window_opaque: PathBuf,
    window_glassy: PathBuf,
}

impl OmarchyThemeFiles {
    /// Resolves the paths from an explicit environment and home directory.
    ///
    /// Omarchy's current-theme link is always below `~/.local/state`; Omarchy
    /// does not relocate it through `XDG_STATE_HOME`. An absent or empty
    /// `XDG_CONFIG_HOME` still uses `~/.config` for the user's shell override.
    #[must_use]
    pub fn from_env(env: &(impl EnvMap + ?Sized), home: &Path) -> Self {
        let nonempty = |key: &str| {
            env.value(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let config_home = nonempty("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let omarchy_state = home.join(".local/state/omarchy");
        let current = omarchy_state.join("current");
        let theme = current.join("theme");
        let opacity_state = omarchy_state.join("toggles/hypr");
        Self {
            colors: theme.join("colors.toml"),
            name: current.join("theme.name"),
            theme_shell: theme.join("shell.toml"),
            user_shell: config_home.join("omarchy").join("shell.toml"),
            omarchy_state,
            window_opaque: opacity_state.join("window-opaque.lua"),
            window_glassy: opacity_state.join("window-glassy.lua"),
            opacity_state,
        }
    }

    /// `$HOME/.local/state/omarchy/current/theme/colors.toml`.
    #[must_use]
    pub fn colors(&self) -> &Path {
        &self.colors
    }

    /// `$HOME/.local/state/omarchy/current/theme.name`.
    #[must_use]
    pub fn name(&self) -> &Path {
        &self.name
    }

    /// `$HOME/.local/state/omarchy/current/theme/shell.toml`.
    #[must_use]
    pub fn theme_shell(&self) -> &Path {
        &self.theme_shell
    }

    /// `$XDG_CONFIG_HOME/omarchy/shell.toml` (user keys override the theme's).
    #[must_use]
    pub fn user_shell(&self) -> &Path {
        &self.user_shell
    }

    /// `$HOME/.local/state/omarchy`, whose presence identifies the desktop.
    #[must_use]
    pub fn omarchy_state(&self) -> &Path {
        &self.omarchy_state
    }

    /// Omarchy's Window Opacity toggle directory.
    #[must_use]
    pub fn opacity_state(&self) -> &Path {
        &self.opacity_state
    }

    /// The file whose presence selects opaque mode.
    #[must_use]
    pub fn window_opaque(&self) -> &Path {
        &self.window_opaque
    }

    /// The file whose presence selects glassy mode when opaque is absent.
    #[must_use]
    pub fn window_glassy(&self) -> &Path {
        &self.window_glassy
    }
}

/// The deck slug of a raw `theme.name` (`active_theme_name`): lowercase,
/// every run outside `[a-z0-9]` becomes one `-`, leading and trailing `-`
/// removed, then cut to 64 characters. May be empty.
#[must_use]
pub fn deck_theme_slug(raw: &str) -> String {
    let mut slug = normalised_slug(raw);
    slug.truncate(MAX_DECK_SLUG_CHARS);
    slug
}

/// The GUI theme name: the same
/// normalisation without the length cut; empty becomes `tokyo-night`.
#[must_use]
pub fn gui_theme_name(raw: &str) -> String {
    let slug = normalised_slug(raw);
    if slug.is_empty() {
        String::from(DEFAULT_GUI_THEME)
    } else {
        slug
    }
}

fn normalised_slug(raw: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for character in raw.to_lowercase().chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(character);
        } else {
            pending_dash = true;
        }
    }
    slug
}

/// The Omarchy themes that ship their own `follow` touch-strip wall
/// (the touch-strip manifest's themes), matched on the deck theme slug. Any
/// other slug, including `""` (no theme named) and a theme Omarchy adds
/// later, takes the neutral default wall, recoloured to the live palette.
#[must_use]
pub fn follow_art(deck_theme: &str) -> FollowArt {
    let wall = match deck_theme {
        "catppuccin-latte" => ThemeWall::CatppuccinLatte,
        "catppuccin" => ThemeWall::Catppuccin,
        "ethereal" => ThemeWall::Ethereal,
        "everforest" => ThemeWall::Everforest,
        "flexoki-light" => ThemeWall::FlexokiLight,
        "gruvbox" => ThemeWall::Gruvbox,
        "hackerman" => ThemeWall::Hackerman,
        "kanagawa" => ThemeWall::Kanagawa,
        "lumon" => ThemeWall::Lumon,
        "matte-black" => ThemeWall::MatteBlack,
        "miasma" => ThemeWall::Miasma,
        "nord" => ThemeWall::Nord,
        "osaka-jade" => ThemeWall::OsakaJade,
        "retro-82" => ThemeWall::Retro82,
        "ristretto" => ThemeWall::Ristretto,
        "rose-pine" => ThemeWall::RosePine,
        "tokyo-night" => ThemeWall::TokyoNight,
        "vantablack" => ThemeWall::Vantablack,
        "white" => ThemeWall::White,
        _ => return FollowArt::Default,
    };
    FollowArt::Theme(wall)
}

impl DeckTheme {
    /// The skin's constant neutral deck projection: shipped Tokyo
    /// Night roles and slug, independent of desktop inputs.
    #[must_use]
    pub fn neutral() -> Self {
        Self::neutral_ref().clone() // clone: existing composition owners retain an independent theme value.
    }

    /// The process-wide neutral deck projection. GUI views borrow this so
    /// rebuilding a frame never reparses the embedded theme roles.
    #[must_use]
    pub fn neutral_ref() -> &'static Self {
        static NEUTRAL: LazyLock<DeckTheme> = LazyLock::new(|| {
            let inputs = OmarchyGuiInputs {
                colors_toml: Some(String::from(
                    myxstream_core::skin::omarchy::NEUTRAL_DECK_COLORS,
                )),
                theme_shell_toml: None,
                user_shell_toml: None,
                theme_name: String::from(DEFAULT_GUI_THEME),
                deck_theme: String::from(DEFAULT_GUI_THEME),
                window_opacity: WindowOpacityMode::Opaque,
            };
            DeckTheme::from_snapshot(&inputs.snapshot(0))
        });
        &NEUTRAL
    }

    /// The deck projection of a skin snapshot: the ten art roles
    /// (`#rrggbb` or the built-in default each), the live art palette
    /// completed from them, the Deck Key palette with the frozen fallbacks,
    /// the deck theme slug (`""` when no theme is named), and the skin's art
    /// choices: the `follow` wall matched from that slug ([`follow_art`])
    /// and the wordmark role.
    #[must_use]
    pub fn from_snapshot(snapshot: &SkinSnapshot) -> Self {
        let tokens = snapshot.mapping.deck.keys;
        let fallback = OmarchySkin::deck_key_fallbacks();
        let keys = KeyPalette::from_tokens(tokens, fallback);
        // The art palette is always dark too.
        let artwork = keys.deck_artwork(
            snapshot.mapping.deck.artwork,
            KeyPalette::is_light_theme(tokens, fallback),
        );
        let art_palette = ArtworkPalette::complete(artwork, None);
        Self {
            artwork,
            art_palette,
            keys,
            wash: snapshot.mapping.deck.wash,
            // clone: the deck theme owns its slug; the snapshot is shared.
            theme: snapshot.deck_theme.clone(),
            art: DeckArt {
                follow: follow_art(&snapshot.deck_theme),
                wordmark: snapshot.mapping.deck.wordmark,
            },
        }
    }
}

impl FixedSkinSource {
    /// The skin with no desktop inputs: every role at the mapping's
    /// built-in default, square corners, the default GUI theme name and no
    /// deck theme (a missing theme). Headless runs and
    /// harnesses.
    #[must_use]
    pub fn builtin() -> Self {
        Self {
            snapshot: Arc::new(OmarchyGuiInputs::default().snapshot(0)),
            follows_desktop: false,
        }
    }
}

/// The Omarchy skin inputs: the four files, read
/// together.
///
/// The corner radius comes from the compositor, not a file, and is supplied
/// through the [`CornerRounding`] seam.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OmarchyGuiInputs {
    colors_toml: Option<String>,
    theme_shell_toml: Option<String>,
    user_shell_toml: Option<String>,
    theme_name: String,
    deck_theme: String,
    window_opacity: WindowOpacityMode,
}

impl Default for OmarchyGuiInputs {
    /// Nothing read: every file absent.
    fn default() -> Self {
        Self {
            colors_toml: None,
            theme_shell_toml: None,
            user_shell_toml: None,
            theme_name: String::from(DEFAULT_GUI_THEME),
            deck_theme: String::new(),
            window_opacity: WindowOpacityMode::Opaque,
        }
    }
}

impl OmarchyGuiInputs {
    /// Reads every input; a missing, unreadable or non-UTF-8 file is absent.
    #[must_use]
    pub fn read(files: &OmarchyThemeFiles, probe: &impl FileProbe) -> Self {
        let name = read_text(probe, &files.name);
        Self {
            colors_toml: read_text(probe, &files.colors),
            theme_shell_toml: read_text(probe, &files.theme_shell),
            user_shell_toml: read_text(probe, &files.user_shell),
            theme_name: gui_theme_name(name.as_deref().unwrap_or(DEFAULT_GUI_THEME)),
            deck_theme: name.as_deref().map(deck_theme_slug).unwrap_or_default(),
            window_opacity: window_opacity(files, probe),
        }
    }

    /// The normalised GUI theme name (never empty).
    #[must_use]
    pub fn theme_name(&self) -> &str {
        &self.theme_name
    }

    /// The deck theme slug (`""` when `theme.name` is missing).
    #[must_use]
    pub fn deck_theme(&self) -> &str {
        &self.deck_theme
    }

    /// The skin snapshot of these inputs with the compositor's
    /// `corner_rounding` (one mapping for the GUI, bar and deck contracts).
    #[must_use]
    pub fn snapshot(&self, corner_rounding: u32) -> SkinSnapshot {
        let mut mapping = OmarchySkin::map(&SkinInput {
            colors_toml: self.colors_toml.as_deref(),
            theme_shell_toml: self.theme_shell_toml.as_deref(),
            user_shell_toml: self.user_shell_toml.as_deref(),
            corner_radius: corner_rounding,
        });
        mapping.gui.window = WindowGrounds::resolve(self.window_opacity, &mapping.gui);
        SkinSnapshot {
            mapping,
            // clone: the snapshot owns its names; the inputs stay readable.
            theme_name: self.theme_name.clone(),
            // clone: as above.
            deck_theme: self.deck_theme.clone(),
            logo: self.logo_colours(),
        }
    }

    /// The theme's spelling of the logo colours (`OmarchySkin::logo_colours`).
    #[must_use]
    pub fn logo_colours(&self) -> LogoColours {
        OmarchySkin::logo_colours(self.colors_toml.as_deref())
    }

    /// Maps the inputs to the GUI token set.
    #[must_use]
    pub fn tokens(&self, corner_radius: u32) -> Tokens {
        let mut tokens = OmarchySkin::map(&SkinInput {
            colors_toml: self.colors_toml.as_deref(),
            theme_shell_toml: self.theme_shell_toml.as_deref(),
            user_shell_toml: self.user_shell_toml.as_deref(),
            corner_radius,
        })
        .gui;
        tokens.window = WindowGrounds::resolve(self.window_opacity, &tokens);
        tokens
    }
}

fn window_opacity(files: &OmarchyThemeFiles, probe: &impl FileProbe) -> WindowOpacityMode {
    if !probe.is_dir(&files.omarchy_state) || probe.is_file(&files.window_opaque) {
        WindowOpacityMode::Opaque
    } else if probe.is_file(&files.window_glassy) {
        WindowOpacityMode::Glassy
    } else {
        WindowOpacityMode::Transparent
    }
}

fn read_text(probe: &impl FileProbe, path: &Path) -> Option<String> {
    let bytes = probe.read(path, MAX_THEME_FILE_BYTES)?;
    String::from_utf8(bytes).ok()
}

/// The change stamps of the theme and Window Opacity inputs, in a fixed order.
type Stamps = [Option<FileStamp>; 8];

fn stamps(files: &OmarchyThemeFiles, probe: &impl FileProbe) -> Stamps {
    [
        probe.stamp(&files.colors),
        probe.stamp(&files.name),
        probe.stamp(&files.theme_shell),
        probe.stamp(&files.user_shell),
        probe.stamp(&files.omarchy_state),
        probe.stamp(&files.opacity_state),
        probe.stamp(&files.window_opaque),
        probe.stamp(&files.window_glassy),
    ]
}

/// What a snapshot was read from: the comparison point of the next tick.
#[derive(Clone, Debug)]
struct Baseline {
    stamps: Stamps,
    rounding: u32,
    snapshot: Arc<SkinSnapshot>,
}

/// The Omarchy skin source: one reader of the theme and
/// window-mode inputs and the compositor rounding for the GUI and deckd.
#[derive(Debug)]
pub struct OmarchySkinSource<P> {
    files: OmarchyThemeFiles,
    probe: P,
    ticker: Arc<dyn Ticker>,
    rounding: Arc<dyn CornerRounding>,
    /// The last [`SkinSource::read`], where a new change stream starts
    /// comparing. lock: written by the synchronous `read` and copied once
    /// by `changes`; there is no task to own it, both are short and never
    /// span an await, and a `watch` would bring tokio into this crate.
    last: Mutex<Option<Baseline>>,
}

impl<P: FileProbe> OmarchySkinSource<P> {
    /// A source over `files` read through `probe`, ticking on `ticker`,
    /// with the corners from `rounding`. Reads nothing yet.
    #[must_use]
    pub fn new(
        files: OmarchyThemeFiles,
        probe: P,
        ticker: Arc<dyn Ticker>,
        rounding: Arc<dyn CornerRounding>,
    ) -> Self {
        Self {
            files,
            probe,
            ticker,
            rounding,
            last: Mutex::new(None),
        }
    }
}

impl<P> SkinSource for OmarchySkinSource<P>
where
    P: FileProbe + Clone + Debug + Send + Sync + Unpin + 'static,
{
    fn follows_desktop(&self) -> bool {
        true
    }

    fn read(&self) -> Arc<SkinSnapshot> {
        // Stamps first: a file that changes during the read is seen again
        // by the next tick, never missed.
        let stamps = stamps(&self.files, &self.probe);
        let rounding = self.rounding.rounding();
        let snapshot =
            Arc::new(OmarchyGuiInputs::read(&self.files, &self.probe).snapshot(rounding));
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Baseline {
            stamps,
            rounding,
            snapshot: Arc::clone(&snapshot), // clone: the baseline and the caller share it.
        });
        snapshot
    }

    fn changes(&self) -> SkinChanges {
        let baseline = self
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(); // clone: the stream compares against its own copy.
        Box::pin(ThemePoll {
            files: self.files.clone(), // clone: the stream outlives this borrow.
            probe: self.probe.clone(), // clone: as above.
            rounding: Arc::clone(&self.rounding), // clone: as above.
            ticks: self.ticker.every(POLL_INTERVAL),
            baseline,
            since_rounding: 0,
            query: None,
        })
    }
}

/// The poll behind [`OmarchySkinSource::changes`].
///
/// Per tick: every fifth tick (or the first, without a baseline) starts a
/// rounding query and waits for it without blocking; then the four inputs
/// are `stat`ed, and only a changed stamp or rounding re-reads and maps
/// them. A snapshot equal to the baseline is not yielded; the first read
/// of a stream without a baseline only sets it.
struct ThemePoll<P> {
    files: OmarchyThemeFiles,
    probe: P,
    rounding: Arc<dyn CornerRounding>,
    ticks: Ticks,
    baseline: Option<Baseline>,
    since_rounding: u64,
    /// The current tick's rounding query, still running.
    query: Option<RoundingQuery>,
}

impl<P: FileProbe> ThemePoll<P> {
    /// The tick's stat-and-compare; `queried` is the rounding this tick
    /// asked for, if it asked.
    fn check(&mut self, queried: Option<u32>) -> Option<Arc<SkinSnapshot>> {
        let stamps = stamps(&self.files, &self.probe);
        let rounding = queried
            .or_else(|| self.baseline.as_ref().map(|baseline| baseline.rounding))
            .unwrap_or_default();
        if let Some(baseline) = &self.baseline
            && baseline.stamps == stamps
            && baseline.rounding == rounding
        {
            return None;
        }
        let snapshot = OmarchyGuiInputs::read(&self.files, &self.probe).snapshot(rounding);
        let Some(baseline) = self.baseline.as_mut() else {
            self.baseline = Some(Baseline {
                stamps,
                rounding,
                snapshot: Arc::new(snapshot),
            });
            return None;
        };
        baseline.stamps = stamps;
        baseline.rounding = rounding;
        if *baseline.snapshot == snapshot {
            return None;
        }
        let snapshot = Arc::new(snapshot);
        baseline.snapshot = Arc::clone(&snapshot); // clone: the baseline and the subscriber share it.
        Some(snapshot)
    }
}

impl<P: FileProbe + Unpin> Stream for ThemePoll<P> {
    type Item = Arc<SkinSnapshot>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            let queried = if let Some(query) = this.query.as_mut() {
                let Poll::Ready(rounding) = query.as_mut().poll(context) else {
                    return Poll::Pending;
                };
                this.query = None;
                Some(rounding)
            } else {
                match this.ticks.as_mut().poll_next(context) {
                    Poll::Pending => return Poll::Pending,
                    // The ticker stopped: the skin is no longer followed.
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Ready(Some(_tick)) => {}
                }
                this.since_rounding = this.since_rounding.saturating_add(1);
                if this.baseline.is_none() || this.since_rounding >= ROUNDING_TICKS {
                    this.since_rounding = 0;
                    this.query = Some(this.rounding.query());
                    continue;
                }
                None
            };
            if let Some(snapshot) = this.check(queried) {
                return Poll::Ready(Some(snapshot));
            }
        }
    }
}
