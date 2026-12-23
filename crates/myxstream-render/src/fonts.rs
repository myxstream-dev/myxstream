//! Aileron text and the injectable fontconfig lookup.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use std::borrow::Cow;
use std::sync::Arc;

use lru::LruCache;
use resvg::usvg::fontdb::Family::Name as NamedSvgFace;
use resvg::usvg::{self, FontFamily as SvgFontFamily, FontStretch, FontStyle, fontdb};

use crate::error::RenderError;

mod face;

pub(crate) use face::{Face, HintedGlyph, pen_origin, run_width};

const AILERON_REGULAR: &[u8] = include_bytes!("../assets/Aileron-Regular.otf");
const AILERON_SEMIBOLD: &[u8] = include_bytes!("../assets/Aileron-SemiBold.otf");
const AILERON_BOLD: &[u8] = include_bytes!("../assets/Aileron-Bold.otf");
pub(crate) static SVG_FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = fontdb::Database::new();
    #[cfg(not(test))]
    fonts.load_system_fonts();
    fonts.load_font_data(AILERON_REGULAR.to_vec());
    fonts.load_font_data(AILERON_BOLD.to_vec());
    Arc::new(fonts)
});

pub(crate) fn svg_font(font: &usvg::Font, fonts: &mut Arc<fontdb::Database>) -> Option<fontdb::ID> {
    let mut families = font
        .families()
        .iter()
        .map(|family| match family {
            SvgFontFamily::Serif => fontdb::Family::Serif,
            SvgFontFamily::SansSerif => fontdb::Family::SansSerif,
            SvgFontFamily::Cursive => fontdb::Family::Cursive,
            SvgFontFamily::Fantasy => fontdb::Family::Fantasy,
            SvgFontFamily::Monospace => fontdb::Family::Monospace,
            SvgFontFamily::Named(name) => NamedSvgFace(name),
        })
        .collect::<Vec<_>>();
    families.push(NamedSvgFace("Aileron"));
    fonts.query(&fontdb::Query {
        families: &families,
        weight: fontdb::Weight(font.weight()),
        style: match font.style() {
            FontStyle::Normal => fontdb::Style::Normal,
            FontStyle::Italic => fontdb::Style::Italic,
            FontStyle::Oblique => fontdb::Style::Oblique,
        },
        stretch: match font.stretch() {
            FontStretch::UltraCondensed => fontdb::Stretch::UltraCondensed,
            FontStretch::ExtraCondensed => fontdb::Stretch::ExtraCondensed,
            FontStretch::Condensed => fontdb::Stretch::Condensed,
            FontStretch::SemiCondensed => fontdb::Stretch::SemiCondensed,
            FontStretch::Normal => fontdb::Stretch::Normal,
            FontStretch::SemiExpanded => fontdb::Stretch::SemiExpanded,
            FontStretch::Expanded => fontdb::Stretch::Expanded,
            FontStretch::ExtraExpanded => fontdb::Stretch::ExtraExpanded,
            FontStretch::UltraExpanded => fontdb::Stretch::UltraExpanded,
        },
    })
}

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const FAILURE_RETRY: Duration = Duration::from_secs(60);
/// Installed font files are counted once, irrespective of how many characters use them.
pub(crate) const FONT_FILE_CACHE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const FONT_FILE_CACHE_ENTRIES: usize = 16;
pub(crate) const FONT_CHARACTER_CACHE_ENTRIES: usize = 4_096;
pub(crate) const FONT_NEGATIVE_CACHE_ENTRIES: usize = 1_024;
pub(crate) const MAX_FONT_FILE_BYTES: usize = 32 * 1024 * 1024;
const FONT_FAMILY_CACHE_ENTRIES: usize = 8;

/// The three stored deck-title families.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FontFamily {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl FontFamily {
    fn fontconfig_name(self) -> &'static str {
        match self {
            Self::Sans => "sans-serif",
            Self::Serif => "serif",
            Self::Mono => "monospace",
        }
    }
}

/// The bundled Aileron face a line of `Sans` text is drawn in.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum FaceWeight {
    #[default]
    Regular,
    SemiBold,
    Bold,
}

impl FaceWeight {
    /// A stored title's face: Bold when its style is bold, else Regular.
    pub(crate) const fn for_title(bold: bool) -> Self {
        if bold { Self::Bold } else { Self::Regular }
    }

    /// Whether an installed face for the same text is requested bold.
    const fn is_bold(self) -> bool {
        matches!(self, Self::Bold)
    }
}

/// One batched request sent through the font lookup seam.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct FontRequest {
    pub family: FontFamily,
    pub bold: bool,
    pub italic: bool,
    /// Every unresolved character in this composition, deduplicated and sorted.
    pub required_characters: String,
}

/// Owned bytes and style facts returned by a font lookup implementation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FontMatch {
    /// Stable file identity (normally the absolute path returned by fontconfig).
    pub file: String,
    /// Face index for a TrueType/OpenType collection.
    pub face_index: u32,
    pub bytes: Vec<u8>,
    pub real_bold: bool,
    pub real_italic: bool,
}

/// A lookup failure. Rendering falls back to bundled Aileron and retries
/// after 60 seconds, so this never turns into a missing key image.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum FontLookupError {
    #[error("font lookup could not be started")]
    Start,
    #[error("font lookup timed out")]
    Timeout,
    #[error("font lookup returned unusable output")]
    Output,
    #[error("the matched font could not be read")]
    Read,
}

/// Synchronous font lookup seam. Deckd constructs the system implementation
/// only in `main`; tests inject a fake and never execute `fc-match`.
pub trait FontLookup: Send + Sync + std::fmt::Debug {
    /// Finds one installed face matching the family, style and whole charset.
    ///
    /// # Errors
    ///
    /// Returns a lookup error when the external seam cannot return a usable
    /// result. Renderers treat lookup failures as a bundled-font fallback.
    fn lookup(&self, request: FontRequest) -> Result<Option<FontMatch>, FontLookupError>;
}

/// A lookup that always selects bundled Aileron.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoFontLookup;

impl FontLookup for NoFontLookup {
    fn lookup(&self, _request: FontRequest) -> Result<Option<FontMatch>, FontLookupError> {
        Ok(None)
    }
}

/// The production `fc-match` command seam. It enforces the specified two
/// second timeout and reads only a bounded matched file.
#[derive(Clone, Debug)]
pub struct SystemFontLookup {
    program: PathBuf,
}

impl SystemFontLookup {
    /// Constructs the system lookup. Only deckd's product `main` should call
    /// this constructor.
    #[must_use]
    #[expect(
        clippy::new_without_default,
        reason = "a system seam has no Default so construction remains visible"
    )]
    pub fn new() -> Self {
        Self {
            program: PathBuf::from("fc-match"),
        }
    }
}

impl FontLookup for SystemFontLookup {
    fn lookup(&self, request: FontRequest) -> Result<Option<FontMatch>, FontLookupError> {
        let mut pattern = String::from(request.family.fontconfig_name());
        if request.bold {
            pattern.push_str(":bold");
        }
        if request.italic {
            pattern.push_str(":italic");
        }
        if !request.required_characters.is_empty() {
            pattern.push_str(":charset=");
            for (index, character) in request.required_characters.chars().enumerate() {
                if index != 0 {
                    pattern.push(' ');
                }
                write!(pattern, "{:04x}", u32::from(character))
                    .map_err(|_| FontLookupError::Output)?;
            }
        }

        let mut child = Command::new(&self.program)
            .arg("-f")
            .arg("%{file}|%{index}|%{weight}|%{slant}")
            .arg(pattern)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| FontLookupError::Start)?;
        let deadline = Instant::now() + LOOKUP_TIMEOUT;
        loop {
            match child.try_wait().map_err(|_| FontLookupError::Output)? {
                Some(status) => {
                    let output = child
                        .wait_with_output()
                        .map_err(|_| FontLookupError::Output)?;
                    if !status.success() {
                        return Ok(None);
                    }
                    return parse_match(&output.stdout);
                }
                None if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                None => {
                    // The process is ours; kill and reap it before returning.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(FontLookupError::Timeout);
                }
            }
        }
    }
}

fn parse_match(stdout: &[u8]) -> Result<Option<FontMatch>, FontLookupError> {
    let text = std::str::from_utf8(stdout).map_err(|_| FontLookupError::Output)?;
    let mut fields = text.trim_end().split('|');
    let path = fields.next().filter(|path| !path.is_empty());
    let face_index = fields.next().and_then(|value| value.parse::<u32>().ok());
    // Fontconfig can print variable-axis values such as `200.0`.
    let weight = fields.next().and_then(|value| value.parse::<f32>().ok());
    let slant = fields.next().and_then(|value| value.parse::<f32>().ok());
    if fields.next().is_some() {
        return Err(FontLookupError::Output);
    }
    let (Some(path), Some(face_index)) = (path, face_index) else {
        return Ok(None);
    };
    let metadata = std::fs::metadata(path).map_err(|_| FontLookupError::Read)?;
    if metadata.len() > MAX_FONT_FILE_BYTES as u64 {
        return Err(FontLookupError::Output);
    }
    let bytes = std::fs::read(path).map_err(|_| FontLookupError::Read)?;
    if bytes.len() > MAX_FONT_FILE_BYTES {
        return Err(FontLookupError::Output);
    }
    Ok(Some(FontMatch {
        file: String::from(path),
        face_index,
        bytes,
        real_bold: weight.is_some_and(|value| value >= 200.0),
        real_italic: slant.is_some_and(|value| value >= 100.0),
    }))
}

#[derive(Clone, Debug)]
pub(crate) struct SelectedFont {
    pub(crate) face: Arc<Face>,
    pub(crate) real_bold: bool,
    pub(crate) real_italic: bool,
    #[cfg(test)]
    source: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedFonts {
    default: SelectedFont,
    selected: HashMap<char, SelectedFont>,
    pub(crate) faux_bold: bool,
    pub(crate) faux_italic: bool,
}

impl PreparedFonts {
    pub(crate) fn select(&self, character: char) -> &SelectedFont {
        self.selected.get(&character).unwrap_or(&self.default)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct FaceKey {
    file: String,
    face_index: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct CharacterKey {
    family: FontFamily,
    bold: bool,
    italic: bool,
    character: char,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct FamilyKey {
    family: FontFamily,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Debug)]
struct CachedFace {
    selected: SelectedFont,
    bytes: usize,
}

#[derive(Debug)]
struct FontCaches {
    faces: LruCache<FaceKey, CachedFace>,
    face_bytes: usize,
    families: LruCache<FamilyKey, FaceKey>,
    negative_families: LruCache<FamilyKey, Instant>,
    characters: LruCache<CharacterKey, FaceKey>,
    negative: LruCache<CharacterKey, Instant>,
}

impl FontCaches {
    fn new() -> Self {
        Self {
            faces: LruCache::unbounded(),
            face_bytes: 0,
            families: LruCache::unbounded(),
            negative_families: LruCache::unbounded(),
            characters: LruCache::unbounded(),
            negative: LruCache::unbounded(),
        }
    }

    fn put_family(&mut self, key: FamilyKey, face: FaceKey) {
        self.negative_families.pop(&key);
        self.families.put(key, face);
        while self.families.len() > FONT_FAMILY_CACHE_ENTRIES {
            self.families.pop_lru();
        }
    }

    fn put_negative_family(&mut self, key: FamilyKey, retry_at: Instant) {
        self.families.pop(&key);
        self.negative_families.put(key, retry_at);
        while self.negative_families.len() > FONT_FAMILY_CACHE_ENTRIES {
            self.negative_families.pop_lru();
        }
    }

    fn put_face(&mut self, key: FaceKey, face: CachedFace) {
        let bytes = face.bytes;
        if let Some(previous) = self.faces.put(key, face) {
            self.face_bytes = self.face_bytes.saturating_sub(previous.bytes);
        }
        self.face_bytes = self.face_bytes.saturating_add(bytes);
        while self.face_bytes > FONT_FILE_CACHE_BYTES || self.faces.len() > FONT_FILE_CACHE_ENTRIES
        {
            let Some((_key, removed)) = self.faces.pop_lru() else {
                self.face_bytes = 0;
                break;
            };
            self.face_bytes = self.face_bytes.saturating_sub(removed.bytes);
        }
    }

    fn put_character(&mut self, key: CharacterKey, face: FaceKey) {
        self.negative.pop(&key);
        self.characters.put(key, face);
        while self.characters.len() > FONT_CHARACTER_CACHE_ENTRIES {
            self.characters.pop_lru();
        }
    }

    fn put_negative(&mut self, key: CharacterKey, retry_at: Instant) {
        self.characters.pop(&key);
        self.negative.put(key, retry_at);
        while self.negative.len() > FONT_NEGATIVE_CACHE_ENTRIES {
            self.negative.pop_lru();
        }
    }
}

pub(crate) struct FontBook {
    /// The bundled regular, semibold and bold faces, in that order.
    bundled: [Arc<Face>; 3],
    lookup: Box<dyn FontLookup>,
    // Mutex rationale: synchronous spawn_blocking renderers
    // share immutable font faces; an actor/channel would serialize CPU work.
    caches: Mutex<FontCaches>,
}

impl std::fmt::Debug for FontBook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FontBook").finish_non_exhaustive()
    }
}

impl FontBook {
    pub(crate) fn new(lookup: Box<dyn FontLookup>) -> Result<Self, RenderError> {
        let bundled = |bytes: &'static [u8]| {
            Face::parse(Cow::Borrowed(bytes), 0)
                .map(Arc::new)
                .ok_or(RenderError::Font)
        };
        Ok(Self {
            bundled: [
                bundled(AILERON_REGULAR)?,
                bundled(AILERON_SEMIBOLD)?,
                bundled(AILERON_BOLD)?,
            ],
            lookup,
            caches: Mutex::new(FontCaches::new()),
        })
    }

    /// Resolves the requested family before fitting, then resolves every
    /// distinct character absent from that face with one charset constraint.
    /// `Sans` text is drawn in the bundled face of `weight`; `Serif`, `Mono`
    /// and installed fallback faces are requested bold only for
    /// [`FaceWeight::Bold`].
    pub(crate) fn prepare(
        &self,
        family: FontFamily,
        weight: FaceWeight,
        italic: bool,
        text: &str,
    ) -> Result<PreparedFonts, RenderError> {
        let bold = weight.is_bold();
        let distinct = text
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect::<BTreeSet<_>>();
        let now = Instant::now();
        let default = self.resolve_family(family, weight, italic, now)?;
        let mut selected = HashMap::new();
        let mut unresolved = Vec::new();
        {
            let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
            for character in distinct.iter().copied() {
                if has_glyph(&default.face, character) {
                    continue;
                }
                let key = CharacterKey {
                    family,
                    bold,
                    italic,
                    character,
                };
                // clone: the character map and this unlocked preparation both
                // retain the small file/index identity.
                let face_key = caches.characters.get(&key).cloned();
                if let Some(face_key) = face_key
                    && let Some(face) = caches.faces.get(&face_key)
                {
                    // clone: FontArc shares the one cached immutable face.
                    selected.insert(character, face.selected.clone());
                    continue;
                }
                if caches
                    .negative
                    .get(&key)
                    .is_some_and(|retry_at| now < *retry_at)
                {
                    continue;
                }
                unresolved.push((key, character));
            }
        }

        if !unresolved.is_empty() {
            let required_characters = unresolved.iter().map(|(_, character)| *character).collect();
            let request = FontRequest {
                family,
                bold,
                italic,
                required_characters,
            };
            let matched = self.lookup.lookup(request).ok().flatten();
            self.record_match(matched, &unresolved, now, &mut selected)?;
        }

        let default_used = distinct
            .iter()
            .any(|character| !selected.contains_key(character));
        let faux_bold = bold
            && selected
                .values()
                .chain(default_used.then_some(&default))
                .any(|font| !font.real_bold);
        let faux_italic = italic
            && selected
                .values()
                .chain(default_used.then_some(&default))
                .any(|font| !font.real_italic);
        Ok(PreparedFonts {
            default,
            selected,
            faux_bold,
            faux_italic,
        })
    }

    fn resolve_family(
        &self,
        family: FontFamily,
        weight: FaceWeight,
        italic: bool,
        now: Instant,
    ) -> Result<SelectedFont, RenderError> {
        if family == FontFamily::Sans {
            return Ok(self.bundled_selection(weight));
        }
        let bold = weight.is_bold();
        let key = FamilyKey {
            family,
            bold,
            italic,
        };
        {
            let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
            let face_key = caches.families.get(&key).cloned();
            if let Some(face_key) = face_key
                && let Some(face) = caches.faces.get(&face_key)
            {
                // clone: FontArc shares the one cached immutable family face.
                return Ok(face.selected.clone());
            }
            if caches
                .negative_families
                .get(&key)
                .is_some_and(|retry_at| now < *retry_at)
            {
                return Ok(self.bundled_selection(weight));
            }
        }

        // Serif and Mono resolve without a charset. A second,
        // batched lookup below is only for glyphs this face lacks.
        let matched = self
            .lookup
            .lookup(FontRequest {
                family,
                bold,
                italic,
                required_characters: String::new(),
            })
            .ok()
            .flatten();
        let parsed = Self::parse_font_match(matched);
        let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
        if let Some((face_key, face)) = parsed {
            // clone: preparation and the face cache share one immutable face.
            let selection = face.selected.clone();
            // clone: the family map and face cache retain the same identity.
            caches.put_face(face_key.clone(), face);
            caches.put_family(key, face_key);
            Ok(selection)
        } else {
            caches.put_negative_family(key, now + FAILURE_RETRY);
            Ok(self.bundled_selection(weight))
        }
    }

    fn record_match(
        &self,
        matched: Option<FontMatch>,
        unresolved: &[(CharacterKey, char)],
        now: Instant,
        selected: &mut HashMap<char, SelectedFont>,
    ) -> Result<(), RenderError> {
        let parsed = Self::parse_font_match(matched);
        let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
        if let Some((face_key, face)) = parsed {
            // clone: the local selection and face cache share one FontArc.
            let selection = face.selected.clone();
            // clone: the face cache and character map both retain its identity.
            caches.put_face(face_key.clone(), face);
            for (key, character) in unresolved {
                if has_glyph(&selection.face, *character) {
                    // clone: each bounded character mapping names the shared face.
                    caches.put_character(*key, face_key.clone());
                    // clone: this composition shares the cached immutable FontArc.
                    selected.insert(*character, selection.clone());
                } else {
                    caches.put_negative(*key, now + FAILURE_RETRY);
                }
            }
        } else {
            for (key, _) in unresolved {
                caches.put_negative(*key, now + FAILURE_RETRY);
            }
        }
        Ok(())
    }

    fn parse_font_match(matched: Option<FontMatch>) -> Option<(FaceKey, CachedFace)> {
        matched.and_then(|matched| {
            if matched.bytes.len() > MAX_FONT_FILE_BYTES || matched.file.len() > 4_096 {
                return None;
            }
            let key = FaceKey {
                file: matched.file,
                face_index: matched.face_index,
            };
            let bytes = matched.bytes.len();
            Face::parse(Cow::Owned(matched.bytes), matched.face_index).map(|face| {
                #[cfg(test)]
                let source = format!("{}#{}", key.file, key.face_index);
                (
                    key,
                    CachedFace {
                        selected: SelectedFont {
                            face: Arc::new(face),
                            real_bold: matched.real_bold,
                            real_italic: matched.real_italic,
                            #[cfg(test)]
                            source,
                        },
                        bytes,
                    },
                )
            })
        })
    }

    /// The bundled face of `weight`. The semibold and bold faces are drawn, so
    /// neither takes a faux bold.
    fn bundled_selection(&self, weight: FaceWeight) -> SelectedFont {
        let [regular, semibold, bold] = &self.bundled;
        let face = match weight {
            FaceWeight::Regular => regular,
            FaceWeight::SemiBold => semibold,
            FaceWeight::Bold => bold,
        };
        SelectedFont {
            // clone: the selection shares the one bundled immutable face.
            face: Arc::clone(face),
            real_bold: weight != FaceWeight::Regular,
            real_italic: false,
            #[cfg(test)]
            source: format!("bundled:Aileron-{weight:?}.otf#0"),
        }
    }
}

fn has_glyph(face: &Face, character: char) -> bool {
    character.is_whitespace() || face.glyph_id(character).is_some()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::{FileFont, FileFontLookup, FontCacheStats};
