//! Control Desk focus stops, carousel rasters, palettes and face projection.

use super::*;

pub(super) const ROOT: &str = "controlDeskHost";
/// `controlDesk`: the desk's focus scope, the
/// focused element when nothing in it can take focus (the cover).
pub(super) const DESK_FOCUS: &str = "controlDesk";
/// Where the root puts focus on the Control Desk when no remembered control
/// is usable: the canvas stop (the default focus), else the desk.
pub const FOCUS_ANCHORS: [&str; 3] = [CANVAS_FOCUS, SETUP_ENTRY_FOCUS, DESK_FOCUS];
pub(super) const CANVAS_FOCUS: &str = "controlCanvas";
pub(super) const SETUP_FOCUS: &str = "controlDeskSetUpDeck";
pub(crate) const ADD_VIRTUAL_FOCUS: &str = "controlDeskAddVirtualDeck";
pub(super) const SETUP_ENTRY_FOCUS: &str = "controlSetupChooserFocus";
pub(super) const DRAWER_TOGGLE: &str = "deckRailDrawerToggle";
pub(super) const DRAWER_BACK: &str = "deckDeviceRailToggle";
pub(super) const DRAWER_PLUGINS: &str = "deckPackages";
pub(super) const DRAWER_SETTINGS: &str = "deckDeviceSettings";
pub(super) const DRAWER_PREPARE: &str = "deckPrepareAuthoring";
pub(super) const DRAWER_DEVICE_PREFIX: &str = "deckDevice-";
pub(super) const STRIP_ZONE_PREFIX: &str = "touchZone_";
pub(super) const RAIL_KEYS_FOCUS: &str = "controlActionsRailKeys";
pub(super) const RAIL_DIALS_FOCUS: &str = "controlActionsRailDials";
pub(super) const PANEL_TABS_FOCUS: &str = "actionsPanelTabs";
pub(super) const ACTION_SEARCH_FOCUS: &str = "controlActionSearch";
/// The container stage's end target, `+ Add a step`.
pub(super) const CONTAINER_ADD_FOCUS: &str = "containerAddStep";
/// A missing action's tile caption.
pub(super) const MISSING_TILE_CAPTION: &str = "Missing · plugin not installed";
/// A landing tile's accessible name.
pub(super) const LANDING_TILE_ACCESSIBLE_NAME: &str = "Add";

/// The refusal of a move between containers or out to the page for any
/// reason other than a lost race.
pub(super) const MOVE_NOT_VALID: &str = "Not moved · That drop is not valid.";
pub(super) const TERMINAL_LAST_BODY: &str = "A page action must be the last action.";
pub(super) const ACTION_SCROLL_ID: &str = "controlActionScroller";
pub(super) const DIALOG_CANCEL_FOCUS: &str = "controlDialogCancel";
pub(super) const DIALOG_ACCEPT_FOCUS: &str = "controlDialogAccept";
pub(super) const SAVE_AS_NAME_FOCUS: &str = "saveAsName";
pub(crate) const DEVICE_SELECT_FOCUS: &str = "controlDeviceSelector";
pub(super) const SETUP_SELECTOR_VALUE: &str = "control.setup.waiting";
pub(crate) const PROFILE_SELECT_FOCUS: &str = "controlProfileSelector";
pub(super) const SAVE_AS_FOCUS: &str = "controlSaveAs";
pub(super) const DELETE_FOCUS: &str = "controlDeleteProfile";
pub(crate) const PROFILES_FOCUS: &str = "controlProfiles";
pub(super) const VIRTUAL_SURFACE_FOCUS: &str = "controlToolbarVirtualSurface";
pub(super) const PAGE_MOVE_EARLIER_FOCUS: &str = "controlCarousel-move-earlier";
pub(super) const PAGE_DELETE_FOCUS: &str = "controlCarousel-delete-page";
pub(super) const PAGE_MOVE_LATER_FOCUS: &str = "controlCarousel-move-later";
pub(super) const EDIT_MENU_FOCUS: &str = "controlEditMenu";
pub(super) const TOUCH_STRIP_FOCUS: &str = "deckTouchDisplay";
/// The Neo Infobar slot's canvas stop.
pub(super) const INFOBAR_FOCUS: &str = "deckInfobar";
pub(super) const APPEARANCE_FIT_FOCUS: &str = "authoringPageAppearanceFit";
pub(super) const APPEARANCE_COLOUR_FOCUS: &str = "pageBackgroundColourChoose";
pub(super) const APPEARANCE_IMAGE_FOCUS: &str = "pageBackgroundImageChoose";
pub(super) const APPEARANCE_CLEAR_IMAGE_FOCUS: &str = "pageBackgroundImageClear";
pub(super) const APPEARANCE_CLEAR_FOCUS: &str = "pageBackgroundClear";
pub(super) const COMPACT_DRAWER_WIDTH: f32 = 960.0;
pub(super) const WIDE_KEY_GAP: f32 = 14.0;
pub(super) const ACTIONS_PANEL_WIDTH: f32 = 400.0;
pub(super) const ACTIONS_PANEL_MIN_WIDTH: f32 = 340.0;
pub(super) const WIDE_ACTIONS_RAIL_WIDTH: f32 = 44.0;
pub(super) const CONTAINER_TILE_HEIGHT: f32 = 104.0;
pub(super) const CONTAINER_COMPACT_TILE_HEIGHT: f32 = 104.0;
pub(super) const CONTAINER_SLOT_TILE_HEIGHT: f32 = 152.0;
pub(super) const CONTAINER_COMPACT_SLOT_TILE_HEIGHT: f32 = 128.0;
pub(super) const CONTAINER_TRAY_HEADER_HEIGHT: f32 = 56.0;
/// The one gap between tray tile columns and before their first column.
pub(super) const CONTAINER_TILE_GAP: f32 = 16.0;
/// A held tray-edge drag advances by this many face-plus-gap cells per second.
pub(super) const CONTAINER_DRAG_SCROLL_CELLS_PER_SECOND: f32 = 2.0;

pub(super) struct TrayEdgeScroll {
    pub(super) target: iced::widget::Id,
    pub(super) pointer: Point,
    pub(super) edge_zone: f32,
    pub(super) distance: f32,
    pub(super) list: Option<i64>,
    pub(super) result: Cell<Option<f32>>,
}

impl Operation<Message> for TrayEdgeScroll {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if id != Some(&self.target) || !bounds.contains(self.pointer) {
            return;
        }
        let direction = if self.pointer.x <= bounds.x + self.edge_zone {
            -1.0
        } else if self.pointer.x >= bounds.x + bounds.width - self.edge_zone {
            1.0
        } else {
            return;
        };
        let maximum = (content_bounds.width - bounds.width).max(0.0);
        let next = (translation.x + direction * self.distance).clamp(0.0, maximum);
        if (next - translation.x).abs() <= f32::EPSILON {
            return;
        }
        state.scroll_to(AbsoluteOffset {
            x: Some(next),
            y: None,
        });
        self.result.set(Some(next));
    }

    fn finish(&self) -> Outcome<Message> {
        self.result.get().map_or(Outcome::None, |offset| {
            Outcome::Some(Message::ContainerAutoScrolled(self.list, offset))
        })
    }
}
pub(super) const CONTAINER_TRAY_OUTER_GAPS: f32 = 6.0;
pub(super) const CONTAINER_TRAY_PADDING: f32 = 8.0;
pub(super) const CONTAINER_TRAY_EDGE_PADDING: f32 = 4.0;
pub(super) const CONTAINER_SWITCH_TAB_WIDTH: f32 = 152.0;
pub(super) const CONTAINER_TILE_PARTING: f32 = 8.0;
pub(super) const TOUCH_PICKER_WIDTH: f32 = 320.0;
pub(super) const TOUCH_PICKER_ROW_HEIGHT: f32 = 30.0;
pub(super) const TOUCH_PICKER_ROW_PADDING: f32 = 6.0;
pub(super) const TOUCH_PREVIEW_WIDTH: f32 = 128.0;
pub(super) const SELECT_WIDTH: f32 = 240.0;
pub(super) const CONTROL_HEIGHT: f32 = 28.0;
pub(super) const NOTICE_MILLIS: u64 = 4_500;
pub(super) const BUSY_NOTICE: &str = "Actions still being executed, please wait.";
pub(super) const PREVIEW_MILLIS: u64 = 75;
pub(super) const ASSIGN_MILLIS: u64 = 350;
/// A slot request a dirty editor's failed write refused.
pub(super) const SLOT_REFUSED_NOTICE: &str = "Control not selected: the edit could not be saved.";
/// A context-menu request a dirty editor's failed write refused.
pub(super) const MENU_REFUSED_NOTICE: &str = "Menu not opened: the edit could not be saved.";
/// A second activation within this interval is a double-click: on a slot it
/// opens a container's stage, on a stage panel row it adds the action.
pub(super) const DOUBLE_ACTIVATION_MILLIS: u64 = 500;
/// A tray edit refused while another write is in flight.
pub(super) const TRAY_BUSY_NOTICE: &str = "Container not changed · The deck is busy. Try again.";
/// A drop on a slot container whose every slot holds a child.
/// A successful stage Ctrl+C.
/// Ctrl+C on a stage row whose action is absent.
pub(super) const MISSING_STEP_COPY_NOTICE: &str = "Not copied · A missing action can't be copied.";
/// Ctrl+C on a stage row whose plugin is installed but not in the
/// catalogue.
pub(super) const PLUGIN_UNAVAILABLE_NOTICE: &str =
    "Not copied · This action's plugin isn't available.";
/// The toast source of the stale-draft warning.
pub(super) const STALE_DRAFT_SOURCE: &str = "control-desk-stale-draft";
pub(super) const SETUP_DWELL: Duration = Duration::from_millis(3_600);
pub(super) const SETUP_ROTATION: Duration = Duration::from_millis(900);
pub(super) const SETUP_RESUME: Duration = Duration::from_millis(2_000);
pub(super) const SETUP_HERO_WIDTH: f32 = 560.0;
pub(super) const SETUP_ENTER: Duration = Duration::from_millis(700);
pub(super) const SETUP_ENTER_REDUCED: Duration = Duration::from_millis(150);
pub(super) const SETUP_COLUMN_CHANGE: Duration = Duration::from_millis(250);
/// The Progress step from which the hero shows the live composition and the
/// device plate (`completed >= 3`, "Publish page 1 to the keys").
pub(super) const SETUP_LIVE_STEP: usize = 3;
pub(super) const SETUP_EXIT: Duration = Duration::from_millis(600);
pub(super) const SETUP_COLUMN_MAX: f32 = 480.0;
pub(super) const SETUP_STAGE_INSET: f32 = 64.0;
pub(super) const SETUP_STAGE_MIN: f32 = 276.0;
pub(super) const SETUP_STAGE_MAX: f32 = 1_080.0;
pub(super) const SETUP_CAPTION_HEIGHT: f32 = 88.0;
pub(super) const SETUP_MIX_LIST_HEIGHT: f32 = 112.0;
pub(super) const SETUP_PRIMARY_WIDTH: f32 = 240.0;

pub(super) const SETUP_DECK_PREFIX: &str = "controlSetupDeck-";
pub(super) const SETUP_PREVIOUS: &str = "controlSetupPrevious";
pub(super) const SETUP_NEXT: &str = "controlSetupNext";
pub(super) const SETUP_NOT_NOW: &str = "controlSetupNotNow";
pub(super) const SETUP_AUDIO: &str = "controlSetupChoiceAudio";
pub(super) const SETUP_BLANK: &str = "controlSetupChoiceBlank";
pub(super) const SETUP_IMPORT: &str = "controlSetupChoiceImport";
pub(super) const SETUP_RESTORE: &str = "controlSetupChoiceRestore";
pub(super) const SETUP_BACK: &str = "controlSetupBack";
pub(super) const SETUP_PRIMARY: &str = "controlSetupPrimary";
pub(super) const SETUP_RETRY: &str = "controlSetupRetry";
pub(super) const SETUP_OPEN: &str = "controlSetupOpenWorkbench";
pub(super) const SETUP_ANOTHER: &str = "controlSetupNextDeck";

/// The focus id of the control that opens a select menu: it keys the
/// menu's row ids (`OmMenu::owner`).
pub(super) const fn select_trigger(kind: SelectKind) -> &'static str {
    match kind {
        SelectKind::Device => DEVICE_SELECT_FOCUS,
        SelectKind::Profile => PROFILE_SELECT_FOCUS,
    }
}

/// The Neo Infobar's one touch-strip zone stop: a zone's own accessibility
/// anchor.
pub(super) fn infobar_zone_id(_index: usize) -> FocusId {
    FocusId(INFOBAR_FOCUS.to_owned())
}

pub(super) fn strip_zone_id(index: usize) -> FocusId {
    FocusId(format!("{STRIP_ZONE_PREFIX}{index}"))
}

/// The zone a [`strip_zone_id`] names.
pub(super) fn strip_zone_index(id: &FocusId) -> Option<usize> {
    id.0.strip_prefix(STRIP_ZONE_PREFIX)?.parse().ok()
}

/// The key that carries the key grid's one Tab stop: the selected key, or
/// the key in the same position while a dial owns the selection.
pub(super) const fn key_stop_index(selection: Selection, keys: usize) -> usize {
    let index = selection.index();
    if index < keys {
        index
    } else {
        keys.saturating_sub(1)
    }
}

/// The strip zone that carries the strip's one roving stop: the selected
/// dial, or the first while a key or the Infobar owns the selection.
pub(super) const fn strip_stop_index(selection: Selection, active: bool) -> usize {
    match selection {
        Selection::Dial(index) if active => index,
        Selection::Dial(_) | Selection::Key(_) | Selection::Infobar => 0,
    }
}

/// Whether `id` is an Add landing tile's focus: the tray's, or a Switch
/// row's (`containerAddStep-<list>`).
pub(super) fn is_landing(id: &FocusId) -> bool {
    id.0 == CONTAINER_ADD_FOCUS
        || id
            .0
            .strip_prefix(CONTAINER_ADD_FOCUS)
            .is_some_and(|rest| rest.starts_with('-'))
}

/// The Switch row a landing tile's focus `id` names; `None` for a tray
/// without rows.
pub(super) fn landing_list(id: &FocusId) -> Option<i64> {
    id.0.strip_prefix(CONTAINER_ADD_FOCUS)?
        .strip_prefix('-')?
        .parse::<i64>()
        .ok()
}

/// The canvas focus stop of `selection`: the key grid's stop or the dial's
/// strip zone.
pub(super) fn canvas_stop_focus(selection: Selection) -> FocusId {
    match selection {
        Selection::Key(_) => FocusId(CANVAS_FOCUS.to_owned()),
        Selection::Dial(index) => strip_zone_id(index),
        Selection::Infobar => FocusId(INFOBAR_FOCUS.to_owned()),
    }
}

/// The picker's rows, in display order.
pub(super) const TOUCH_CHOICES: [TouchChoice; 13] = [
    TouchChoice::None,
    TouchChoice::Source(TouchSource::Follow),
    TouchChoice::Source(TouchSource::Grid),
    TouchChoice::Source(TouchSource::Dither),
    TouchChoice::Source(TouchSource::Ramp),
    TouchChoice::Source(TouchSource::Scanlines),
    TouchChoice::Source(TouchSource::Dotmatrix),
    TouchChoice::Source(TouchSource::Tiles),
    TouchChoice::Source(TouchSource::Hatch),
    TouchChoice::Source(TouchSource::Bricks),
    TouchChoice::Source(TouchSource::Stars),
    TouchChoice::Source(TouchSource::Synthgrid),
    TouchChoice::Custom,
];

/// The picker's rows: the background choices, then, after a divider, the
/// copy action.
pub(super) const TOUCH_ROWS: [TouchChoice; 14] = [
    TOUCH_CHOICES[0],
    TOUCH_CHOICES[1],
    TOUCH_CHOICES[2],
    TOUCH_CHOICES[3],
    TOUCH_CHOICES[4],
    TOUCH_CHOICES[5],
    TOUCH_CHOICES[6],
    TOUCH_CHOICES[7],
    TOUCH_CHOICES[8],
    TOUCH_CHOICES[9],
    TOUCH_CHOICES[10],
    TOUCH_CHOICES[11],
    TOUCH_CHOICES[12],
    TouchChoice::CopyToPages,
];

/// A row's label (`manifest.json` pattern names); `follow` is the skin's.
pub(super) const fn touch_label(choice: TouchChoice) -> &'static str {
    match choice {
        TouchChoice::None => "None",
        TouchChoice::Custom => "Custom image…",
        TouchChoice::CopyToPages => "Copy to all other pages…",
        TouchChoice::Source(source) => match source {
            TouchSource::Follow => "",
            TouchSource::Grid => "Hairline grid",
            TouchSource::Dither => "Dither floor",
            TouchSource::Ramp => "Brand ramp",
            TouchSource::Scanlines => "Scanlines",
            TouchSource::Dotmatrix => "Dot matrix",
            TouchSource::Tiles => "Tiles",
            TouchSource::Hatch => "Hatch",
            TouchSource::Bricks => "Bricks",
            TouchSource::Stars => "Starfield",
            TouchSource::Synthgrid => "Floor grid",
        },
    }
}

/// `touchStripOption_<value>`.
pub(super) fn touch_option_id(choice: TouchChoice) -> FocusId {
    FocusId(format!("touchStripOption_{}", choice.value()))
}

pub(super) fn touch_choice_of(id: &FocusId) -> Option<TouchChoice> {
    TOUCH_ROWS
        .into_iter()
        .find(|choice| touch_option_id(*choice) == *id)
}

pub(super) fn drawer_device_id(device: &DeviceId) -> FocusId {
    FocusId(format!("{DRAWER_DEVICE_PREFIX}{}", device.as_str()))
}

/// A control's visible title, including the unavailable caption.
pub(super) fn control_title(control: &myxstream_ipc::dto::deck::layout::Control) -> &str {
    let parts = control.parts();
    if parts.invalid.is_some() {
        return "Invalid";
    }
    parts
        .states
        .as_slice()
        .get(usize::from(parts.initial_state.get()))
        .map_or("", |state| state.title.as_str())
}

/// A page's one-based number and the page count, for a composed Neo bar.
pub(super) fn page_position(pages: &[Page], page: &Page) -> Option<(usize, usize)> {
    pages
        .iter()
        .position(|candidate| candidate.id == page.id)
        .map(|index| (index + 1, pages.len()))
}

/// The one-page Neo keeps the chosen tint hue at 35 % per channel
/// This local fallback is replaced by deckd's exact reported
/// colour as soon as a live table or page preview arrives.
pub(super) fn one_page_touch_colour(mut colour: iced::Color) -> iced::Color {
    colour.r *= 0.35;
    colour.g *= 0.35;
    colour.b *= 0.35;
    colour
}

/// A page's display name: its stored
/// name, or "Page N" by its 1-based position `number` when unnamed.
pub(super) fn page_display_name(page: &Page, number: usize) -> String {
    page.name
        .as_ref()
        .map_or_else(|| format!("Page {number}"), |name| name.as_str().to_owned())
}

/// An owned page description for the carousel compositor. The daemon's
/// preview result fills the optional faces before this reaches the blocking
/// renderer; titles and empty-slot geometry come from the authoritative
/// layout so a refused preview still produces the correct placeholder.
/// `position` is the page's one-based number and the page count, which a
/// Neo's composed info bar shows.
pub(super) fn carousel_face_spec(
    page: &Page,
    position: Option<(usize, usize)>,
    columns: usize,
    face: Size,
    kind: DeckHeroKind,
    virtual_device: bool,
    device_faces: myxstream_widgets::deck::DeviceFaceColors,
) -> FaceSpec {
    let model = kind.model();
    let native_display = model.and_then(|model| deck_geometry::geometry(model).display);
    let mut physical = myxstream_widgets::deck::deck_geometry(kind, face.width);
    if virtual_device && let Some(geometry) = &mut physical {
        geometry.display = None;
        geometry.sensor_displays.clear();
        geometry.dials.clear();
    }
    let key_size = physical
        .as_ref()
        .and_then(|geometry| geometry.keys.first())
        .map_or(KEY_SIZE, |key| key.width);
    let gap = physical
        .as_ref()
        .and_then(|geometry| geometry.keys.get(1).zip(geometry.keys.first()))
        .map_or(WIDE_KEY_GAP, |(next, first)| {
            next.x - (first.x + first.width)
        });
    // A Neo's window is its info bar (no dials), so the
    // composed face draws the bar the live workbench shows.
    let info_bar = physical
        .as_ref()
        .filter(|geometry| geometry.dials.is_empty() && geometry.display.is_some())
        .filter(|geometry| !geometry.sensor_displays.is_empty())
        .map(|_| {
            let multiple_pages = position.is_some_and(|(_, count)| count > 1);
            FaceInfoBar {
                name: page_display_name(page, position.map_or(1, |(number, _)| number)),
                position,
                touch_tint: [multiple_pages; 2],
                touch_colour: (!multiple_pages).then(|| one_page_touch_colour(device_faces.accent)),
                face: None,
                empty: !matches!(page.infobar, Patch::Set(_)),
            }
        });
    FaceSpec {
        info_bar,
        page_id: page.id.as_str().to_owned(),
        face,
        model,
        geometry: physical.clone(), // clone: layout sizing and the owned compositor spec share this small geometry table.
        show_dials: !virtual_device,
        device_faces: Some(device_faces),
        columns,
        key_size,
        gap,
        keys: page
            .keys
            .as_slice()
            .iter()
            .map(|control| FaceKey {
                glyph: String::new(),
                title: control.as_ref().map_or("", control_title).to_owned(),
                role: "textHeading".to_owned(),
                empty: control.is_none(),
                selected: false,
                face: None,
                meter: None,
            })
            .collect(),
        strip: physical
            .as_ref()
            .is_some_and(|geometry| !geometry.dials.is_empty())
            .then_some(native_display)
            .flatten()
            .map(|display| FaceStrip {
                native_width: u32::from(display.size.width),
                native_height: u32::from(display.size.height),
                zones: (0..physical.as_ref().map_or(0, |geometry| geometry.dials.len()))
                    .map(|index| page.dials.as_slice().get(index).and_then(Option::as_ref))
                    .map(|control| FaceZone {
                        occupied: control.is_some(),
                        selected: false,
                        title: control.map_or("", control_title).to_owned(),
                        face: None,
                    })
                    .collect(),
            }),
    }
}

/// Every input which changes an owned carousel raster. Holding the token
/// allocation makes pointer identity a cheap, reuse-safe skin generation.
#[derive(Clone, Debug)]
pub struct CarouselRasterSignature<Pages = Vec<Page>> {
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    /// The complete ordered page content. `deck.profile.navigate` commits a
    /// new profile revision without changing this value, while every input
    /// to a page preview changes it.
    pub(super) pages: Pages,
    pub(super) compact: bool,
    pub(super) scale_bits: u32,
    pub(super) face_width_bits: u32,
    pub(super) face_height_bits: u32,
    pub(super) palette: PaletteChoice,
    pub(super) theme: Option<Digest>,
    /// The palette digest stamped on the exact live table being composed.
    pub(super) table_theme: Option<Digest>,
    pub(super) tokens: Arc<Tokens>,
}

impl<Left: AsRef<[Page]>, Right: AsRef<[Page]>> PartialEq<CarouselRasterSignature<Right>>
    for CarouselRasterSignature<Left>
{
    fn eq(&self, other: &CarouselRasterSignature<Right>) -> bool {
        let left = self.pages.as_ref();
        let right = other.pages.as_ref();
        self.same_live_scope(other)
            && self.same_render_inputs(other)
            && left.len() == right.len()
            && left.iter().zip(right).all(|(left, right)| {
                left.id == right.id
                    && left.keys == right.keys
                    && left.dials == right.dials
                    // The Neo Infobar is a preview input too.
                    && left.infobar == right.infobar
                    // A page name reaches a raster only through the
                    // Infobar face it draws, when the Infobar holds a control.
                    && (!matches!(left.infobar, Patch::Set(_)) || left.name == right.name)
                    && left.appearance == right.appearance
            })
    }
}

impl<Pages> CarouselRasterSignature<Pages> {
    pub(super) fn same_live_scope<Other>(&self, other: &CarouselRasterSignature<Other>) -> bool {
        self.device == other.device && self.profile == other.profile
    }

    /// Whether the local compositor would draw the same held face table.
    pub(super) fn same_render_inputs<Other>(&self, other: &CarouselRasterSignature<Other>) -> bool {
        self.compact == other.compact
            && self.scale_bits == other.scale_bits
            && self.face_width_bits == other.face_width_bits
            && self.face_height_bits == other.face_height_bits
            && self.palette == other.palette
            && self.theme == other.theme
            && self.table_theme == other.table_theme
            && Arc::ptr_eq(&self.tokens, &other.tokens)
    }
}

impl CarouselRasterSignature<&[Page]> {
    pub(super) fn into_owned(self) -> CarouselRasterSignature {
        CarouselRasterSignature {
            device: self.device,
            profile: self.profile,
            pages: self.pages.to_vec(),
            compact: self.compact,
            scale_bits: self.scale_bits,
            face_width_bits: self.face_width_bits,
            face_height_bits: self.face_height_bits,
            palette: self.palette,
            theme: self.theme,
            table_theme: self.table_theme,
            tokens: self.tokens,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct CarouselCurrentRasterPending {
    pub(super) page: String,
    pub(super) signature: CarouselRasterSignature,
    pub(super) table_generation: Option<u64>,
    pub(super) controls: u64,
}

#[derive(Clone, Debug)]
pub(super) struct CarouselRasterInputs {
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    pub(super) compact: bool,
    pub(super) scale_bits: u32,
    pub(super) face_width_bits: u32,
    pub(super) face_height_bits: u32,
    pub(super) palette: PaletteChoice,
    pub(super) theme: Option<Digest>,
    pub(super) tokens: Arc<Tokens>,
}

impl<Pages> From<&CarouselRasterSignature<Pages>> for CarouselRasterInputs {
    fn from(signature: &CarouselRasterSignature<Pages>) -> Self {
        Self {
            device: signature.device.clone(), // clone: each installed page owns its scope record.
            profile: signature.profile.clone(), // clone: each installed page owns its scope record.
            compact: signature.compact,
            scale_bits: signature.scale_bits,
            face_width_bits: signature.face_width_bits,
            face_height_bits: signature.face_height_bits,
            palette: signature.palette,
            theme: signature.theme.clone(), // clone: installed pages own the optional theme digest.
            tokens: Arc::clone(&signature.tokens), // clone: installed pages share immutable skin tokens.
        }
    }
}

impl PartialEq for CarouselRasterInputs {
    fn eq(&self, other: &Self) -> bool {
        self.device == other.device
            && self.profile == other.profile
            && self.compact == other.compact
            && self.scale_bits == other.scale_bits
            && self.face_width_bits == other.face_width_bits
            && self.face_height_bits == other.face_height_bits
            && self.palette == other.palette
            && self.theme == other.theme
            && Arc::ptr_eq(&self.tokens, &other.tokens)
    }
}

impl Eq for CarouselRasterInputs {}

impl CarouselRasterInputs {
    pub(super) fn same_live_scope(&self, other: &Self) -> bool {
        self.device == other.device && self.profile == other.profile
    }
}

pub(super) const CAROUSEL_RASTER_BATCH_DEADLINE: Duration = Duration::from_secs(2);
pub(super) const CAROUSEL_RASTER_RETRY_DELAY: Duration = Duration::from_millis(250);
pub(super) const CAROUSEL_RASTER_MAX_ATTEMPTS: u8 = 3;

/// Why one page was absent from an all-page carousel raster batch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CarouselRasterFailure {
    Timeout,
    RpcError,
    ComposeFailure,
}

impl CarouselRasterFailure {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::RpcError => "RPC error",
            Self::ComposeFailure => "compose failure",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct CarouselRasterRetry {
    pub(super) signature: CarouselRasterSignature,
    pub(super) attempts: u8,
    pub(super) missing: BTreeSet<String>,
    pub(super) reported_retry_kinds: BTreeSet<CarouselRasterFailure>,
    pub(super) ready: bool,
}

pub(crate) fn device_face_colors(
    device: &myxstream_ipc::dto::deck::device::DeviceState,
    status: Option<&myxstream_ipc::dto::deck::status::DeckStatus>,
    skin: &Skin,
) -> myxstream_widgets::deck::DeviceFaceColors {
    let _ = device;
    match palette_choice(status) {
        PaletteChoice::Themed => skin.device_faces(),
        PaletteChoice::Neutral => skin
            .with_device_key_palette(myxstream_artwork::DeckTheme::neutral_ref().keys)
            .device_faces(),
    }
}

pub(crate) fn deck_wash_colour(
    status: Option<&myxstream_ipc::dto::deck::status::DeckStatus>,
    skin: &Skin,
    slot: u8,
) -> myxstream_core::skin::Color {
    match palette_choice(status) {
        PaletteChoice::Themed => skin.tokens().wash.colour(slot),
        PaletteChoice::Neutral => myxstream_artwork::DeckTheme::neutral_ref()
            .wash
            .colour(slot),
    }
}

pub(super) fn shown_palette_choice(link: &DeckLinkState) -> PaletteChoice {
    link.shown()
        .and_then(|shown| link.model().device(shown))
        .map_or(PaletteChoice::Neutral, |_| {
            palette_choice(link.model().status.as_ref())
        })
}

pub(super) fn palette_theme_digest(
    palette: PaletteChoice,
    status: Option<&myxstream_ipc::dto::deck::status::DeckStatus>,
) -> Option<Digest> {
    if palette == PaletteChoice::Themed {
        status.map(|status| status.parts().theme_digest.clone()) // clone: the cache identity owns the digest across snapshots.
    } else {
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CarouselPaletteIdentity {
    pub(super) palette: PaletteChoice,
    pub(super) theme: Option<Digest>,
}

pub(super) fn carousel_palette_identity(
    status: Option<&myxstream_ipc::dto::deck::status::DeckStatus>,
) -> CarouselPaletteIdentity {
    let palette = palette_choice(status);
    CarouselPaletteIdentity {
        palette,
        theme: palette_theme_digest(palette, status),
    }
}

pub(super) fn palette_live_page<'a>(
    live_page: Option<&'a Id>,
    pages: &[PageSlot],
) -> Option<&'a Id> {
    live_page.filter(|id| pages.iter().any(|page| page.id == id.as_str()))
}

pub(super) fn supersede_palette_pages(
    faces: &mut FaceCache,
    live_page: Option<&Id>,
    pages: &[PageSlot],
) {
    faces.supersede_pages(palette_live_page(live_page, pages).map(Id::as_str));
}

pub(super) fn shown_device_face_colors(
    link: &DeckLinkState,
    skin: &Skin,
) -> myxstream_widgets::deck::DeviceFaceColors {
    link.shown()
        .and_then(|shown| link.model().device(shown))
        .map_or_else(
            || skin.device_faces(),
            |device| device_face_colors(device, link.model().status.as_ref(), skin),
        )
}

impl Eq for CarouselRasterSignature {}

#[derive(Clone, Copy)]
pub(super) enum SlotKey {
    Key(usize),
    Dial(usize),
    /// The Neo Infobar slot; its live face is `infobar:0`.
    Infobar,
}

impl SlotKey {
    pub(super) fn cache_key(self) -> String {
        match self {
            Self::Key(index) => format!("key:{index}"),
            Self::Dial(index) => format!("dial:{index}"),
            Self::Infobar => "infobar:0".to_owned(),
        }
    }
}

/// The cache keys of `now`'s slots whose image an edit since `then`
/// changed: the control in the slot, or the background beneath it (the key
/// wall under every key, the strip under every segment).
pub(super) fn changed_slots(then: &Page, now: &Page) -> Vec<String> {
    let key_wall = then.appearance.keys != now.appearance.keys;
    let strip = then.appearance.touch_strip != now.appearance.touch_strip;
    let mut slots = Vec::new();
    for (index, control) in now.keys.as_slice().iter().enumerate() {
        if key_wall || then.keys.as_slice().get(index) != Some(control) {
            slots.push(SlotKey::Key(index).cache_key());
        }
    }
    for (index, control) in now.dials.as_slice().iter().enumerate() {
        if strip || then.dials.as_slice().get(index) != Some(control) {
            slots.push(SlotKey::Dial(index).cache_key());
        }
    }
    if then.infobar != now.infobar {
        slots.push(SlotKey::Infobar.cache_key());
    }
    slots
}

/// Lights a composed Neo bar's touch points as deckd reports them:
/// from a held live table, or from the page preview.
pub(super) fn light_touch_points(
    bar: &mut FaceInfoBar,
    points: myxstream_ipc::dto::deck::live::LiveTouchPoints,
) {
    bar.touch_tint = [points.lit; 2];
    bar.touch_colour = Some(myxstream_widgets::theme::iced_color(points.rgb.rgb()));
}

/// The slots of a page plane that draw `deck.authoring.previewPage`'s
/// faces: every slot of a page with no held live table, and on a held page
/// only the slots whose held control the layout has replaced.
#[derive(Debug, Default)]
pub(super) struct PreviewSlots {
    pub(super) keys: BTreeSet<usize>,
    pub(super) dials: BTreeSet<usize>,
    pub(super) infobar: bool,
}

impl PreviewSlots {
    pub(super) fn all(spec: &FaceSpec) -> Self {
        Self {
            keys: (0..spec.keys.len()).collect(),
            dials: (0..spec.strip.as_ref().map_or(0, |strip| strip.zones.len())).collect(),
            infobar: spec.info_bar.is_some(),
        }
    }
}

/// Installs the daemon's requested preview faces into one carousel page
/// specification. Slots outside `previewed` retain their held live faces.
pub(super) fn apply_page_preview(
    spec: &mut FaceSpec,
    preview: &PreviewPageResult,
    previewed: &PreviewSlots,
) -> Option<()> {
    for (index, (key, image)) in spec
        .keys
        .iter_mut()
        .zip(preview.keys.as_slice())
        .enumerate()
    {
        if previewed.keys.contains(&index) {
            key.face = match image {
                Some(image) => Some(FaceImage::decode(image.png(), image.to_wire()).ok()?),
                None => None,
            };
        }
    }
    if let Some(strip) = &mut spec.strip {
        for (index, (zone, image)) in strip
            .zones
            .iter_mut()
            .zip(preview.dials.as_slice())
            .enumerate()
        {
            if previewed.dials.contains(&index) {
                zone.face = match image {
                    Some(image) => Some(FaceImage::decode(image.png(), image.to_wire()).ok()?),
                    None => None,
                };
            }
        }
    }
    // `infobar`: `null` keeps the local name.
    if let (true, Some(bar), Patch::Set(image)) =
        (previewed.infobar, &mut spec.info_bar, &preview.infobar)
    {
        bar.face = Some(FaceImage::decode(image.png(), image.to_wire()).ok()?);
    }
    // The preview face carries its revision's touch points.
    if let (true, Some(bar), Some(points)) = (
        previewed.infobar,
        &mut spec.info_bar,
        preview.infobar_touch_points,
    ) {
        light_touch_points(bar, points);
    }
    Some(())
}

/// Canvas slots whose device capabilities require a live face.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct DrawnSlots {
    pub(super) keys: usize,
    pub(super) dials: usize,
}

impl DrawnSlots {
    pub(super) fn from_capabilities(capabilities: Capabilities) -> Self {
        Self {
            keys: if capabilities.visual {
                usize::try_from(capabilities.key_count.get()).unwrap_or(usize::MAX)
            } else {
                0
            },
            dials: if capabilities.touch_strip {
                usize::try_from(capabilities.dial_count.get()).unwrap_or(usize::MAX)
            } else {
                0
            },
        }
    }

    pub(super) const fn is_empty(self) -> bool {
        self.keys == 0 && self.dials == 0
    }

    pub(super) const fn contains(self, slot: SlotKey) -> bool {
        match slot {
            SlotKey::Key(index) => index < self.keys,
            SlotKey::Dial(index) => index < self.dials,
            // Only a deck with a window reports the Infobar slot.
            SlotKey::Infobar => true,
        }
    }

    pub(super) fn contains_cache_key(self, key: &str) -> bool {
        key == "infobar:0"
            || key
                .strip_prefix("key:")
                .and_then(|index| index.parse::<usize>().ok())
                .is_some_and(|index| index < self.keys)
            || key
                .strip_prefix("dial:")
                .and_then(|index| index.parse::<usize>().ok())
                .is_some_and(|index| index < self.dials)
    }
}

/// The one admission rule for every Control Desk set-up route.
///
/// Non-visual devices such as the Pedal still have controls and are prepared
/// through the same chooser; only their hardware preview is absent.
pub(super) const fn is_waiting(parts: &DeviceStateParts) -> bool {
    parts.connected && parts.supported && !parts.prepared
}

pub(super) type FaceDecodeInput = (
    Digest,
    myxstream_ipc::dto::deck::values::DialImage,
    String,
    DeviceId,
);
pub(super) type FaceDecodeFailure = (Digest, String, String, DeviceId);

pub(super) fn decode_faces(
    pngs: Vec<FaceDecodeInput>,
) -> (HashMap<Digest, FaceImage>, Vec<FaceDecodeFailure>) {
    let mut decoded = HashMap::new();
    let mut failed = Vec::new();
    for (digest, image, slot, device) in pngs {
        match FaceImage::decode(image.png(), image.to_wire()) {
            Ok(face) => {
                decoded.insert(digest, face);
            }
            Err(error) => failed.push((digest, error.to_string(), slot, device)),
        }
    }
    (decoded, failed)
}

/// The identity of a device's live face table: a new one is applied.
pub(super) fn frames_signature(
    device_id: &DeviceId,
    live: Option<&crate::model::deck::LiveFaces>,
) -> String {
    format!(
        "{}:{:?}",
        device_id.as_str(),
        live.map(|faces| (
            faces.revision,
            faces.generation,
            &faces.profile_id,
            &faces.page_id,
            faces.source,
            faces.composed_revision,
            &faces.theme_digest,
            &faces.slots,
            faces.fingerprints().collect::<Vec<_>>(),
        ))
    )
}

/// What a table is composed from and how this device's canvas draws it.
pub(super) fn table_context(
    now: Instant,
    model: &crate::model::deck::DeckModel,
    device_id: &DeviceId,
    live: Option<&crate::model::deck::LiveFaces>,
) -> TableContext {
    TableContext {
        now,
        composed: live.map_or(Revision::ZERO, |faces| faces.composed_revision),
        drawn: model
            .device(device_id)
            .map_or_else(DrawnSlots::default, |device| {
                DrawnSlots::from_capabilities(device.parts().capabilities)
            }),
    }
}

/// A guarded replacement for app-owned carousel artwork.
#[derive(Clone, Debug)]
pub enum CarouselRasterBatch {
    All {
        signature: CarouselRasterSignature,
        pages: Arc<HashMap<String, Arc<FaceRaster>>>,
        slot: Option<Arc<FaceRaster>>,
        failures: BTreeMap<String, CarouselRasterFailure>,
    },
    Current {
        signature: CarouselRasterSignature,
        page: String,
        raster: Arc<FaceRaster>,
    },
}

pub(super) const fn fit_value(fit: Fit) -> &'static str {
    match fit {
        Fit::Fit => "fit",
        Fit::Fill => "fill",
        Fit::Stretch => "stretch",
        Fit::Tile => "tile",
        Fit::Center => "center",
    }
}

pub(super) fn parse_fit(value: &str) -> Option<Fit> {
    [Fit::Fit, Fit::Fill, Fit::Stretch, Fit::Tile, Fit::Center]
        .into_iter()
        .find(|fit| fit_value(*fit) == value)
}

pub(super) fn desk_button<'a>(
    label: &'static str,
    object_name: &'static str,
    message: Message,
    ctx: &ViewCtx<'a>,
) -> OmButton<'a, Message> {
    let id = FocusId(object_name.to_owned());
    OmButton::new(label, ctx.skin)
        .app(true)
        .object_name(object_name)
        .accessible_name(label)
        .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the widget owns the id while the focus model is queried.
        .ring_visible(ctx.focus.shows_ring(&id))
        .on_press(message)
}

pub(super) fn carousel_stop_id(stop: &CarouselStop) -> FocusId {
    let suffix = match stop {
        CarouselStop::MoveEarlier => PAGE_MOVE_EARLIER_FOCUS
            .trim_start_matches("controlCarousel-")
            .to_owned(),
        CarouselStop::DeletePage => PAGE_DELETE_FOCUS
            .trim_start_matches("controlCarousel-")
            .to_owned(),
        CarouselStop::MoveLater => PAGE_MOVE_LATER_FOCUS
            .trim_start_matches("controlCarousel-")
            .to_owned(),
        CarouselStop::Previous => "previous".to_owned(),
        CarouselStop::Chip(page) => format!("page-{page}"),
        CarouselStop::NewPage => "new-page".to_owned(),
        CarouselStop::Next => "next".to_owned(),
        CarouselStop::Slot => "slot".to_owned(),
    };
    FocusId(format!("controlCarousel-{suffix}"))
}

pub(super) fn focused_carousel_stop(
    focused: Option<&FocusId>,
    slots: &[PageSlot],
) -> Option<CarouselStop> {
    let focused = focused?;
    [
        CarouselStop::MoveEarlier,
        CarouselStop::DeletePage,
        CarouselStop::MoveLater,
        CarouselStop::Previous,
        CarouselStop::NewPage,
        CarouselStop::Next,
        CarouselStop::Slot,
    ]
    .into_iter()
    .chain(slots.iter().filter(|slot| !slot.new_page).map(|slot| {
        // clone: the derived stop owns the page id beyond the borrowed slot iterator.
        CarouselStop::Chip(slot.id.clone())
    }))
    .find(|stop| carousel_stop_id(stop) == *focused)
}

pub(super) fn action_row_focus(index: usize) -> FocusId {
    FocusId(format!("controlActionRow-{index}"))
}

pub(super) fn container_row_focus(index: usize) -> FocusId {
    FocusId(format!("containerTrayRow-{index}"))
}

/// The selected action's editor, and the body that holds its shown tab.
pub(super) const CONTAINER_CHILD_EDITOR: &str = "containerChildEditor";
pub(super) const EDITOR_PANEL_BODY: &str = "omPanelBody";
pub(super) const CONTROL_EDITOR: &str = "keyEditor";
pub(super) const INFOBAR_EDITOR: &str = "infobarEditor";

/// The first node named `name` in tree order.
pub(super) fn named_node<'a>(nodes: &'a [Node], name: &str) -> Option<&'a Node> {
    nodes.iter().find_map(|node| {
        if node.semantics.object_name.as_deref() == Some(name) {
            Some(node)
        } else {
            named_node(&node.children, name)
        }
    })
}

/// The first live, enabled Tab stop of the selected action's shown tab,
/// and whether it is a text entry.
pub(super) fn child_tab_first_stop(nodes: &[Node]) -> Option<(FocusId, bool)> {
    let editor = named_node(nodes, CONTAINER_CHILD_EDITOR)?;
    let body = named_node(&editor.children, EDITOR_PANEL_BODY)?;
    body.children
        .iter()
        .find_map(|node| focus_stop(node, "editor.title"))
        .or_else(|| body.children.iter().find_map(first_stop))
}

fn focus_stop(node: &Node, wanted: &str) -> Option<(FocusId, bool)> {
    if !node.semantics.state.enabled || !node.semantics.state.visible {
        return None;
    }
    if let Some(id) = node
        .semantics
        .focus
        .as_ref()
        .filter(|id| id.0 == wanted && node.semantics.actions.focus)
    {
        return Some((
            // clone: the returned focus stop owns the id after this semantic node is dropped.
            id.clone(),
            crate::models::focus::is_text_entry(node.semantics.role),
        ));
    }
    node.children
        .iter()
        .find_map(|child| focus_stop(child, wanted))
}

/// The first live, enabled focus stop below `node`, and whether it is a
/// text entry.
pub(super) fn first_stop(node: &Node) -> Option<(FocusId, bool)> {
    if !node.semantics.state.enabled || !node.semantics.state.visible {
        return None;
    }
    if let Some(id) = node
        .semantics
        .focus
        .as_ref()
        .filter(|_| node.semantics.actions.focus)
    {
        // clone: the focus request owns the id beyond the tree's borrow.
        let id = id.clone();
        return Some((id, crate::models::focus::is_text_entry(node.semantics.role)));
    }
    node.children.iter().find_map(first_stop)
}

/// The first field in the shown tab or in the placement's Action form.
pub(super) fn control_editor_first_stop(
    nodes: &[Node],
    tab: ControlEntryTab,
) -> Option<(FocusId, bool)> {
    if let Some(editor) = named_node(nodes, CONTROL_EDITOR) {
        return match tab {
            ControlEntryTab::Shown => editor.children.iter().find_map(first_editor_field_stop),
            ControlEntryTab::Placed | ControlEntryTab::PlacedAction => {
                ["keyEditorColumn", "dialSections"].iter().find_map(|name| {
                    named_node(&editor.children, name)
                        .and_then(|body| body.children.iter().find_map(first_editor_field_stop))
                })
            }
        };
    }
    let editor = named_node(nodes, INFOBAR_EDITOR)?;
    editor.children.iter().find_map(first_stop)
}

fn first_editor_field_stop(node: &Node) -> Option<(FocusId, bool)> {
    if !node.semantics.state.enabled || !node.semantics.state.visible {
        return None;
    }
    if let Some(id) = node.semantics.focus.as_ref().filter(|id| {
        let name = id.0.as_str();
        node.semantics.actions.focus
            && node.semantics.role != Role::Text
            && name != "editor.tabs"
            && !name.starts_with("editor.reset-")
            && !matches!(
                name,
                "editor.states"
                    | "editor.remove"
                    | "editor.close"
                    | "editor.reload"
                    | "editor.retry"
            )
    }) {
        return Some((
            // clone: the focus request outlives this semantic tree.
            id.clone(),
            crate::models::focus::is_text_entry(node.semantics.role),
        ));
    }
    node.children.iter().find_map(first_editor_field_stop)
}

/// The selected action's editor tab that is not shown: `appearance` or
/// `action`.
pub(super) fn unselected_child_tab(nodes: &[Node]) -> Option<String> {
    nodes.iter().find_map(|node| {
        let tab = node
            .semantics
            .focus
            .as_ref()
            .and_then(|id| id.0.strip_prefix("editor.child-tabs.tab."))
            .filter(|_| node.semantics.accessible.selected == Some(false));
        tab.map(str::to_owned)
            .or_else(|| unselected_child_tab(&node.children))
    })
}

pub(super) fn action_row_index(id: &FocusId) -> Option<usize> {
    id.0.strip_prefix("controlActionRow-")?.parse().ok()
}

/// Whether `id` is one of the open actions panel's focus stops: its tabs,
/// its search field or a row of its tree.
pub(super) fn focus_in_actions_panel(id: &FocusId) -> bool {
    id.0 == PANEL_TABS_FOCUS || id.0 == ACTION_SEARCH_FOCUS || action_row_index(id).is_some()
}
