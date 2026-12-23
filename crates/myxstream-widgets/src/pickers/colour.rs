//! `XColourPicker`: the deck roles as
//! swatches, a Custom hex field, an optional Theme choice and a live
//! preview.
//!
//! A swatch press, or Return/Space on the swatch grid, selects that role;
//! only Use colour or Return in a valid Custom hex field applies. Cancel,
//! Escape and an outside click close without a change.

use iced::widget::{Space, column, container, row, stack};
use iced::{Alignment, Element, Length};
use myxstream_artwork::{KeyPalette, deck_colour};
use myxstream_core::skin::Color;
use myxstream_core::values::{ColorOrTheme, DeckColourRole, HexColor};

use super::hex_colour;
use super::style::SwatchState;
use crate::fields::is_hex_colour;
use crate::focus::FocusId;
use crate::om::control::{Click, Control, Decoration, KeyOutcome, Paint, Target};
use crate::om::{ButtonVariant, DialogDismiss, OmButton, OmChip, OmDialog, OmTextInput};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::ChipKind;
use crate::text::{OmSectionLabel, OmText, TextRole};
use crate::theme::Skin;

// The dialogue's geometry is Tier A layout (the design size): frozen. The
// swatches' size, gap, edges and selection frame are the skin's
// (`PickerStyle::colour_swatch`).

/// `dialogWidth`.
pub const WIDTH: f32 = 360.0;
/// Two named choices per row, six rows.
pub const COLUMNS: usize = 2;
/// The body column's spacing.
const BODY_SPACING: f32 = 8.0;
/// The hex row: `spacing: 10`, the hex field 104 px wide
/// beside Theme and 120 px without it, the 30 px preview.
pub(crate) const HEX_ROW_GAP: f32 = 10.0;
pub(crate) const HEX_WIDTH: f32 = 120.0;
const HEX_WIDTH_THEMED: f32 = 104.0;
pub(crate) const PREVIEW: f32 = 30.0;

/// The twelve roles, in their canonical order.
pub const ROLES: [DeckColourRole; 12] = DeckColourRole::ALL;

/// Focus identities of the picker's Tab stops: the swatch grid (one stop),
/// Hex, Theme (keys only), Cancel, Use colour.
pub mod focus {
    use crate::focus::FocusId;

    #[must_use]
    pub fn swatches() -> FocusId {
        FocusId("colour.swatches".to_owned())
    }

    /// Activation-only anchor for one role swatch; it is not a Tab stop.
    #[must_use]
    pub fn swatch(index: usize) -> FocusId {
        FocusId(format!("colour.swatch.{index}"))
    }

    #[must_use]
    pub fn hex() -> FocusId {
        FocusId("colour.hex".to_owned())
    }

    #[must_use]
    pub fn theme() -> FocusId {
        FocusId("colour.theme".to_owned())
    }

    #[must_use]
    pub fn cancel() -> FocusId {
        FocusId("colour.cancel".to_owned())
    }

    #[must_use]
    pub fn use_colour() -> FocusId {
        FocusId("colour.use".to_owned())
    }
}

/// Resolves a role through the edited deck's effective palette.
#[must_use]
pub fn role_colour(palette: &KeyPalette, role: DeckColourRole) -> Color {
    deck_colour(role, palette)
}

/// The role's colour as an upper-case `#RRGGBB` string.
#[must_use]
pub fn role_hex(palette: &KeyPalette, role: DeckColourRole) -> String {
    let colour = role_colour(palette, role);
    format!("#{:02X}{:02X}{:02X}", colour.red, colour.green, colour.blue)
}

/// The role's label: camel case split into lower-case words.
#[must_use]
pub const fn role_label(role: DeckColourRole, neutral: bool) -> &'static str {
    if neutral {
        role.neutral_label()
    } else {
        role.label()
    }
}

/// Which appearance field the session edits (`fieldId`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColourField {
    /// The text colour; Theme paints `textHeading`.
    Foreground,
    /// The key colour; Theme paints `bgDeeper`.
    Background,
    /// The custom colour of a key or dial plate.
    Plate,
    /// The Key background dialogue's page colour (never Theme).
    PageBackground,
}

impl ColourField {
    /// The dialogue title the host gives the session.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Foreground => "Text colour",
            Self::Background | Self::PageBackground => "Background colour",
            Self::Plate => "Plate colour",
        }
    }
}

/// One picker session, owned by the app.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColourPickerState {
    field: ColourField,
    context: String,
    /// The field's colour when the dialogue opened (`value`).
    value: ColorOrTheme,
    hex: String,
    role: Option<DeckColourRole>,
    allow_theme: bool,
    focus_index: usize,
}

/// What the picker asks of its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum ColourEvent {
    /// A swatch click: focus the grid and select that role.
    Pick(usize),
    /// Return/Space on the grid: select the focused role.
    PickFocused,
    /// Arrows on the grid: move the focused swatch by this many cells.
    Move(isize),
    /// The hex field changed.
    Hex(String),
    /// Return in the hex field, with the field's text.
    Submit(String),
    /// Theme (keys only).
    Theme,
    Cancel,
    UseColour,
    /// Escape or an outside click.
    Dismiss(DialogDismiss),
    /// A click gave a control focus.
    Focus(FocusId),
}

/// What the app does after an event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ColourOutcome {
    /// Write this value (`""` follows the theme) and close (`applied`).
    Applied(ColorOrTheme),
    /// Close without a change (`cancelled`).
    Cancelled,
    /// Move the app's focus here.
    Focus(FocusId),
}

impl ColourPickerState {
    /// Resets the session on open: the hex shows the field's
    /// value upper-cased; the grid focus starts on the matching role, else
    /// the first.
    #[must_use]
    pub fn open(
        field: ColourField,
        context: impl Into<String>,
        value: ColorOrTheme,
        allow_theme: bool,
        palette: &KeyPalette,
    ) -> Self {
        let role = match value {
            ColorOrTheme::Role(role) => Some(role),
            ColorOrTheme::Theme | ColorOrTheme::Hex(_) => None,
        };
        let hex = match value {
            ColorOrTheme::Theme => String::new(),
            ColorOrTheme::Hex(hex) => hex.to_string().to_uppercase(),
            ColorOrTheme::Role(role) => role_hex(palette, role),
        };
        let focus_index = role
            .and_then(|role| ROLES.iter().position(|candidate| *candidate == role))
            .unwrap_or(0);
        Self {
            field,
            context: context.into(),
            value,
            hex,
            role,
            allow_theme,
            focus_index,
        }
    }

    /// What an assistive-technology Click on a swatch anchor emits.
    #[must_use]
    pub fn swatch_activation(&self, id: &FocusId) -> Option<ColourEvent> {
        let index = id.0.strip_prefix("colour.swatch.")?.parse::<usize>().ok()?;
        (index < ROLES.len()).then_some(ColourEvent::Pick(index))
    }

    #[must_use]
    pub fn hex(&self) -> &str {
        &self.hex
    }

    #[must_use]
    pub fn context(&self) -> &str {
        &self.context
    }

    #[must_use]
    pub const fn field(&self) -> ColourField {
        self.field
    }

    #[must_use]
    pub const fn allow_theme(&self) -> bool {
        self.allow_theme
    }

    #[must_use]
    pub const fn focus_index(&self) -> usize {
        self.focus_index
    }

    /// `themeChosen: allowTheme && hexText === ""`.
    #[must_use]
    pub fn theme_chosen(&self) -> bool {
        self.allow_theme && self.role.is_none() && self.hex.is_empty()
    }

    /// `hexValid`: Theme, or `^#[0-9A-Fa-f]{6}$`.
    #[must_use]
    pub fn hex_valid(&self) -> bool {
        self.theme_chosen() || is_hex_colour(&self.hex)
    }

    /// `selectedRole`: the role whose colour the hex names.
    #[must_use]
    pub const fn selected_role(&self) -> Option<DeckColourRole> {
        self.role
    }

    /// The role name under the preview: `Theme`, the role's words, or
    /// `custom`.
    #[must_use]
    pub fn role_name(&self, neutral: bool) -> String {
        if self.theme_chosen() {
            "Theme".to_owned()
        } else {
            self.selected_role().map_or_else(
                || "Custom".to_owned(),
                |role| role_label(role, neutral).to_owned(),
            )
        }
    }

    /// Focuses and selects the swatch at `index`.
    pub fn pick(&mut self, index: usize, palette: &KeyPalette) {
        let Some(role) = ROLES.get(index) else {
            return;
        };
        self.focus_index = index;
        self.role = Some(*role);
        self.hex = role_hex(palette, *role);
    }

    /// Moves the grid focus by `delta`, clamped.
    pub fn move_by(&mut self, delta: isize) {
        let last = ROLES.len() - 1;
        self.focus_index = self.focus_index.saturating_add_signed(delta).min(last);
        if delta < 0 && self.focus_index > last {
            self.focus_index = 0;
        }
    }

    /// Re-resolves a selected role when the edited deck's effective palette
    /// changes while the dialogue is open. Custom text remains authored text.
    pub fn palette_changed(&mut self, palette: &KeyPalette) {
        if let Some(role) = self.role {
            self.hex = role_hex(palette, role);
        }
    }

    /// The upper-cased value, only when valid.
    #[must_use]
    pub fn apply(&self) -> Option<ColorOrTheme> {
        if self.theme_chosen() {
            return Some(ColorOrTheme::Theme);
        }
        if let Some(role) = self.role {
            return Some(ColorOrTheme::Role(role));
        }
        HexColor::parse(&self.hex).ok().map(ColorOrTheme::Hex)
    }

    /// Applies one event.
    pub fn update(&mut self, event: ColourEvent, palette: &KeyPalette) -> Option<ColourOutcome> {
        match event {
            ColourEvent::Pick(index) => {
                // The click published the grid's focus already.
                self.pick(index, palette);
                None
            }
            ColourEvent::PickFocused => {
                self.pick(self.focus_index, palette);
                None
            }
            ColourEvent::Move(delta) => {
                self.move_by(delta);
                None
            }
            ColourEvent::Hex(text) => {
                self.role = None;
                self.hex = text;
                None
            }
            ColourEvent::Submit(text) => {
                if self.role.is_none_or(|role| text != role_hex(palette, role)) {
                    self.role = None;
                }
                self.hex = text;
                self.apply().map(ColourOutcome::Applied)
            }
            ColourEvent::Theme => {
                if self.allow_theme {
                    self.role = None;
                    self.hex.clear();
                }
                None
            }
            ColourEvent::UseColour => self.apply().map(ColourOutcome::Applied),
            ColourEvent::Cancel | ColourEvent::Dismiss(_) => Some(ColourOutcome::Cancelled),
            ColourEvent::Focus(id) => Some(ColourOutcome::Focus(id)),
        }
    }
}

/// The picker dialogue for one [`ColourPickerState`].
#[derive(Debug)]
pub struct XColourPicker<'a> {
    state: &'a ColourPickerState,
    skin: &'a Skin,
    palette: &'a KeyPalette,
    neutral: bool,
    focused: Option<&'a FocusId>,
    ring_visible: bool,
}

impl<'a> XColourPicker<'a> {
    #[must_use]
    pub fn new(
        state: &'a ColourPickerState,
        skin: &'a Skin,
        palette: &'a KeyPalette,
        neutral: bool,
    ) -> Self {
        Self {
            state,
            skin,
            palette,
            neutral,
            focused: None,
            ring_visible: false,
        }
    }

    #[must_use]
    pub fn focused(mut self, focused: Option<&'a FocusId>, ring_visible: bool) -> Self {
        self.focused = focused;
        self.ring_visible = ring_visible;
        self
    }

    fn is_focused(&self, id: &FocusId) -> bool {
        self.focused == Some(id)
    }

    /// The whole dialog: the standard product chrome around the picker body.
    #[must_use]
    pub fn into_dialog(self) -> OmDialog<'a, ColourEvent> {
        let skin = self.skin;
        let actions = self.footer_actions();
        OmDialog::standard_named(
            self.body(),
            Some(self.state.context.to_uppercase()),
            self.state.field.title(),
            "colourPickerTitle",
            skin,
        )
        .component_type("XColourPicker")
        .value(match self.state.value {
            ColorOrTheme::Theme => String::new(),
            ColorOrTheme::Hex(hex) => hex.to_string(),
            ColorOrTheme::Role(role) => role.as_str().to_owned(),
        })
        .footer(OmDialog::standard_footer(
            None::<&'static str>,
            actions,
            skin,
        ))
        .width(WIDTH)
        .accent(true)
        .dismiss_on_escape(true)
        .object_name("keyColourPicker")
        .on_dismiss(ColourEvent::Dismiss)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the colour picker's body together"
    )]
    fn body(&self) -> Element<'a, ColourEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let state = self.state;
        let selected = state.selected_role();
        let grid_id = focus::swatches();
        let grid_focused = self.is_focused(&grid_id);
        let gap = skin.style().colour_swatch(skin, SwatchState::default()).gap;
        let mut rows = column![].spacing(gap);
        for chunk in ROLES.chunks(COLUMNS).enumerate() {
            let (row_index, roles_in_row) = chunk;
            let mut cells = row![].spacing(gap);
            for (offset, role) in roles_in_row.iter().enumerate() {
                let index = row_index * COLUMNS + offset;
                let spelling = role.as_str();
                let choice = row![
                    swatch(
                        skin,
                        self.palette,
                        self.neutral,
                        *role,
                        index,
                        SwatchState {
                            current: selected == Some(*role),
                            focused: grid_focused && index == state.focus_index,
                            focus_visible: self.ring_visible,
                        },
                    ),
                    OmText::new(role_label(*role, self.neutral), skin)
                        .role(TextRole::BodySmall)
                        .object_name(format!("colourSwatchLabel_{spelling}")),
                ]
                .spacing(gap)
                .align_y(Alignment::Center);
                cells = cells.push(container(choice).width(Length::FillPortion(1)));
            }
            rows = rows.push(cells);
        }
        let mut grid_semantics = Semantics::new("Item", Role::List);
        grid_semantics.object_name = Some("colourSwatchGrid".to_owned());
        grid_semantics.name = Some("Theme colours".to_owned());
        grid_semantics.focus = Some(grid_id);
        grid_semantics.actions.focus = true;
        grid_semantics.state.active_focus = grid_focused;
        grid_semantics.accessible.current_index = i64::try_from(state.focus_index).ok();
        grid_semantics.accessible.count = i64::try_from(ROLES.len()).ok();
        let grid = Control::new(grid_semantics, rows)
            .focused(grid_focused)
            .on_key(|press| {
                use iced::keyboard::key::Named;
                let columns = isize::try_from(COLUMNS).unwrap_or(2);
                let outcome = match press.named()? {
                    Named::ArrowLeft => ColourEvent::Move(-1),
                    Named::ArrowRight => ColourEvent::Move(1),
                    Named::ArrowUp => ColourEvent::Move(-columns),
                    Named::ArrowDown => ColourEvent::Move(columns),
                    Named::Enter | Named::Space => ColourEvent::PickFocused,
                    _ => return None,
                };
                Some(KeyOutcome::Publish(outcome))
            });
        let hex_id = focus::hex();
        let valid = state.hex_valid();
        let hex = OmTextInput::new(state.hex.as_str(), skin)
            .placeholder("#RRGGBB")
            .width(if state.allow_theme {
                HEX_WIDTH_THEMED
            } else {
                HEX_WIDTH
            })
            .invalid(!valid, if valid { "" } else { "Use #RRGGBB." })
            .accessible_name("Colour hex")
            .object_name("colourHexInput")
            // clone: the focus identity is reported, compared and published.
            .focus(hex_id.clone(), self.is_focused(&hex_id))
            .ring_visible(self.ring_visible)
            .on_focus(ColourEvent::Focus(hex_id))
            .on_edit(ColourEvent::Hex)
            .on_accept(ColourEvent::Submit);
        let theme_colour = match state.field {
            ColourField::Foreground => {
                crate::theme::iced_color(role_colour(self.palette, DeckColourRole::Foreground))
            }
            ColourField::Background | ColourField::PageBackground | ColourField::Plate => {
                crate::theme::iced_color(role_colour(self.palette, DeckColourRole::KeyGround))
            }
        };
        let preview = if state.theme_chosen() {
            theme_colour
        } else if valid {
            hex_colour(&state.hex).unwrap_or(roles.bg_deeper)
        } else {
            roles.bg_deeper
        };
        let mut hex_row = row![hex]
            .spacing(HEX_ROW_GAP)
            .align_y(iced::Alignment::Center);
        if state.allow_theme {
            let theme_id = focus::theme();
            hex_row = hex_row.push(
                OmButton::new("Theme", skin)
                    .variant(ButtonVariant::Outline)
                    .selected(state.theme_chosen())
                    .object_name("colourPickerTheme")
                    // clone: the focus identity is both reported and compared.
                    .focus(theme_id.clone(), self.is_focused(&theme_id))
                    .ring_visible(self.ring_visible)
                    .on_press(ColourEvent::Theme),
            );
        }
        let mut preview_semantics = Semantics::new("Rectangle", Role::Image);
        preview_semantics.object_name = Some("colourPreview".to_owned());
        preview_semantics.state.color = Some(crate::semantics::SemanticColor::from_iced(preview));
        hex_row = hex_row
            .push(SemanticWidget::new(
                preview_semantics,
                OmChip::new(
                    Space::new().width(PREVIEW).height(PREVIEW),
                    ChipKind::Swatch(preview),
                    skin,
                ),
            ))
            .push(
                OmText::new(state.role_name(self.neutral), skin)
                    .role(TextRole::BodySmall)
                    .color(roles.text_secondary)
                    .object_name("colourRoleName"),
            );
        column![
            OmSectionLabel::new("Deck colours", skin),
            grid,
            OmSectionLabel::new("Custom", skin),
            hex_row,
        ]
        .spacing(BODY_SPACING)
        .width(Length::Fill)
        .into()
    }

    /// Cancel then Use colour; the standard footer spaces them.
    fn footer_actions(&self) -> [Element<'a, ColourEvent>; 2] {
        let skin = self.skin;
        let cancel_id = focus::cancel();
        let use_id = focus::use_colour();
        [
            OmButton::new("Cancel", skin)
                .variant(ButtonVariant::Outline)
                .object_name("colourPickerCancel")
                // clone: the focus identity is both reported and compared.
                .focus(cancel_id.clone(), self.is_focused(&cancel_id))
                .ring_visible(self.ring_visible)
                .on_press(ColourEvent::Cancel)
                .into(),
            OmButton::new("Use colour", skin)
                .variant(ButtonVariant::Primary)
                .enabled_action(self.state.hex_valid())
                .object_name("colourPickerUse")
                // clone: the focus identity is both reported and compared.
                .focus(use_id.clone(), self.is_focused(&use_id))
                .ring_visible(self.ring_visible)
                .on_press(ColourEvent::UseColour)
                .into(),
        ]
    }
}

/// One swatch: the role colour, an accent focus ring and a check on the
/// current value. Focus and value are deliberately independent.
fn swatch<'a>(
    skin: &'a Skin,
    palette: &'a KeyPalette,
    neutral: bool,
    role: DeckColourRole,
    index: usize,
    state: SwatchState,
) -> Element<'a, ColourEvent> {
    let style = skin.style().colour_swatch(
        skin,
        SwatchState {
            current: false,
            focused: state.focused,
            // Focus uses the normal accent ring, not the old heading ring.
            focus_visible: false,
        },
    );
    let fill = crate::theme::iced_color(role_colour(palette, role));
    let spelling = role.as_str();
    let mut semantics = Semantics::new("Rectangle", Role::ListItem);
    semantics.object_name = Some(format!("colourSwatch_{spelling}"));
    semantics.name = Some(role_label(role, neutral).to_owned());
    semantics.state.color = Some(crate::semantics::SemanticColor::from_iced(fill));
    semantics.accessible.selected = Some(state.current);
    semantics.actions.press = true;
    semantics.focus = Some(focus::swatch(index));
    let check: Element<'a, ColourEvent> = if state.current {
        container(
            OmText::new("✓", skin)
                .bold()
                .align(crate::text::Align::Center)
                .color(super::swatch_ink(skin, fill, false, false))
                .object_name(format!("colourSwatchCheck_{spelling}")),
        )
        .width(style.size)
        .height(style.size)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        Space::new().width(style.size).height(style.size).into()
    };
    let content = stack![Space::new().width(style.size).height(style.size), check];
    let mut control = Control::new(semantics, content)
        .decoration(
            Decoration::fill(Target::Whole, Paint::Fixed(fill))
                .border(style.edge.width, style.edge.color)
                .corners(style.radius),
        )
        .on_click(Some(Click::Messages(vec![
            ColourEvent::Focus(focus::swatches()),
            ColourEvent::Pick(index),
        ])));
    if let Some(selection) = &style.selection {
        control = control.ring(Decoration::ring_styled(Target::Whole, selection));
    }
    control.into()
}
