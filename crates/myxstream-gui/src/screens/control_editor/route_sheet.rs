//! Form state and keyboard routing for the selected container child.

use iced::widget::column;
use iced::{Element, Length};
use myxstream_actions::Settings;
use myxstream_actions::schema::FieldTab;
use myxstream_widgets::fields::{FieldMsg, FieldState, editor_layout};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{
    NumberRules, OmNumberField, OmScrollView, OmTabs, OmTextInput, TabItem, TabsVariant,
};
use myxstream_widgets::text::{OmSectionLabel, OmText, TextRole, Wrap};
use myxstream_widgets::theme::Skin;

use crate::models::focus::FocusModel;

/// The route sheet's control ids.
pub mod ids {
    use myxstream_widgets::focus::FocusId;

    fn id(name: &str) -> FocusId {
        FocusId(format!("editor.route.{name}"))
    }

    #[must_use]
    pub fn title() -> FocusId {
        id("title")
    }
    #[must_use]
    pub fn slot() -> FocusId {
        id("slot")
    }
    #[must_use]
    pub fn list() -> FocusId {
        id("list")
    }
    #[must_use]
    pub fn state() -> FocusId {
        id("state")
    }
    #[must_use]
    pub fn press_release() -> FocusId {
        id("press-release")
    }
    #[must_use]
    pub fn after() -> FocusId {
        id("after")
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the child editor keeps independent title, timing and action capability flags"
)]
pub struct ChildRow {
    pub title: String,
    pub title_enabled: bool,
    pub press_release_ms: u32,
    pub after_ms: u32,
    pub press_release_set: bool,
    pub after_set: bool,
    /// Whether this child takes container delays: not Delay or Audio
    /// condition.
    pub takes_delays: bool,
    pub slot: Option<String>,
    pub list: Option<String>,
    pub state: Option<String>,
    pub state_options: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub enum Message {
    Title(String),
    PressRelease(f64),
    After(f64),
    ContainerState(String),
    Field(FieldMsg),
    /// A plugin child's `Configure action…`: its Property Inspector opens
    /// for the child's own context.
    ConfigurePlugin,
    LiveConfiguration(crate::inspector::Request),
    Focus(FocusId),
}

#[derive(Debug, Default)]
pub struct State {
    pub children: Vec<ChildRow>,
    pub selected: usize,
    pub delays_enabled: bool,
    pub slot_label: Option<String>,
    pub slot_options: Vec<(String, String)>,
    pub list_label: Option<String>,
    pub list_options: Vec<(String, String)>,
    pub state_ownership: StateOwnership,
    pub fields: FieldState,
    pub canonical: Settings,
}

impl State {
    pub fn update(&mut self, message: &Message) {
        match *message {
            Message::Title(ref title) => {
                if let Some(child) = self.children.get_mut(self.selected) {
                    title.clone_into(&mut child.title);
                }
            }
            // Either delay stores the pair (100, 100 by default), so both
            // count.
            Message::PressRelease(value) => {
                if let Some(child) = self.children.get_mut(self.selected) {
                    child.press_release_ms = delay(value);
                    child.press_release_set = true;
                    child.after_set = true;
                }
            }
            Message::After(value) => {
                if let Some(child) = self.children.get_mut(self.selected) {
                    child.after_ms = delay(value);
                    child.press_release_set = true;
                    child.after_set = true;
                }
            }
            Message::ContainerState(ref value) => {
                if let Some(child) = self.children.get_mut(self.selected) {
                    // clone: the message value is borrowed while the row owns its selection.
                    child.state = Some(value.clone());
                }
            }
            _ => {}
        }
    }

    /// The message a keyboard or accessibility activation of `id` sends:
    /// exactly the one its pointer click sends.
    #[must_use]
    pub fn activate(&self, id: &FocusId) -> Option<Message> {
        if let Some(value) = OmTabs::<Message>::tab_value(&ids::state(), id) {
            return Some(Message::ContainerState(value.to_owned()));
        }
        if *id == super::focus("configure-plugin") {
            return Some(Message::ConfigurePlugin);
        }
        None
    }

    /// The message an accessibility `SetValue` on `target` sends: the text
    /// as typed into that control.
    #[must_use]
    pub fn set_value(&self, target: &FocusId, text: &str) -> Option<Message> {
        if self.children.is_empty() {
            return None;
        }
        if *target == ids::title() {
            return Some(Message::Title(text.to_owned()));
        }
        let number = || text.trim().parse::<f64>().ok();
        if *target == ids::press_release() {
            return number().map(Message::PressRelease);
        }
        if *target == ids::after() {
            return number().map(Message::After);
        }
        None
    }

    /// The selected action's zones, top to bottom at full width,
    /// for the editor to place under its preview in one scrolling column.
    /// The Appearance tab holds Text and Face; the Action tab holds the
    /// Settings (or the Plugin zone in its place), then Timing. The tray owns
    /// placement, selection and order; the editor footer
    /// owns Remove and Close.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the child inspector keeps its two tab grammars and shared route controls together"
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "the child inspector's tabs take each zone the editor builds from the catalogue"
    )]
    pub fn child_editor<'a>(
        &'a self,
        skin: &'a Skin,
        focus: &'a FocusModel,
        tab: FieldTab,
        text_form: Option<Element<'a, FieldMsg>>,
        face_form: Option<Element<'a, FieldMsg>>,
        action_form: Option<Element<'a, FieldMsg>>,
        plugin_zone: Option<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let layout = editor_layout(skin);
        let label_gap = layout.editor_label_gap;
        let row_gap = layout.row_gap;
        let section_gap = layout.editor_section_gap;
        let Some(child) = self.children.get(self.selected) else {
            return OmText::new("Action unavailable", skin).into();
        };
        let title_id = ids::title();
        if tab == FieldTab::Appearance {
            let title = column![
                OmSectionLabel::new("Title", skin).caption(),
                OmTextInput::new(child.title.as_str(), skin)
                    .app(true)
                    .accessible_name("Title")
                    .object_name("routeChildTitle")
                    .focus(title_id.clone(), focus.is_focused(&title_id)) // clone: focus styling borrows the id after the field owns it.
                    .ring_visible(focus.shows_ring(&title_id))
                    .enabled_action(child.title_enabled)
                    .width(Length::Fill)
                    .on_edit(Message::Title)
                    .on_focus(Message::Focus(title_id)),
                OmText::new(
                    "Names this action in the list. The control keeps the container's own title.",
                    skin,
                )
                .role(TextRole::BodySmall)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name("routeChildTitleHelper"),
            ]
            .spacing(label_gap);
            let title: Element<'a, Message> = match text_form {
                Some(form) => column![title, form.map(Message::Field)]
                    .spacing(row_gap)
                    .into(),
                None => title.into(),
            };
            let mut content = column![myxstream_widgets::fields::editor_section(
                "AppearanceZone",
                "containerChildTextZone".to_owned(),
                "containerChildTextZoneHeader".to_owned(),
                "containerChildTextZoneContent".to_owned(),
                "Text".to_owned(),
                title,
                true,
                skin,
            )]
            .spacing(section_gap)
            .width(Length::Fill);
            if let Some(form) = face_form {
                content = content.push(myxstream_widgets::fields::editor_section(
                    "AppearanceZone",
                    "containerChildFaceZone".to_owned(),
                    "containerChildFaceZoneHeader".to_owned(),
                    "containerChildFaceZoneContent".to_owned(),
                    "Face".to_owned(),
                    form.map(Message::Field),
                    false,
                    skin,
                ));
            }
            return content.into();
        }

        let mut content = column![].spacing(section_gap).width(Length::Fill);
        let mut has_section = false;
        let sets = child.state.as_deref().and_then(|selected| {
            (!child.state_options.is_empty()).then(|| {
                let id = ids::state();
                let tabs = OmTabs::new(
                    child
                        .state_options
                        .iter()
                        .map(|(value, label)| TabItem::new(value.as_str(), label.as_str())),
                    selected,
                    skin,
                )
                .variant(TabsVariant::Joined)
                .object_name("routeContainerState")
                // clone: focus styling borrows the id after the tabs own it.
                .focus(id.clone(), focus.is_focused(&id))
                .ring_visible(focus.shows_ring(&id))
                .on_activate(Message::ContainerState);
                let tabs: Element<'a, Message> = if child.state_options.len() > 3 {
                    OmScrollView::new(tabs, skin)
                        .pan_both(true)
                        .persistent_bars(true)
                        .height(Length::Shrink)
                        .into()
                } else {
                    tabs.into()
                };
                column![OmSectionLabel::new("Sets", skin), tabs].spacing(label_gap)
            })
        });
        if let Some(zone) = plugin_zone {
            let body: Element<'a, Message> = match sets {
                Some(sets) => column![sets, zone].spacing(row_gap).into(),
                None => zone,
            };
            content = content.push(myxstream_widgets::fields::editor_section(
                "ActionZone",
                "containerChildPluginZone".to_owned(),
                "containerChildPluginZoneHeader".to_owned(),
                "containerChildPluginZoneContent".to_owned(),
                "Plugin".to_owned(),
                body,
                true,
                skin,
            ));
            has_section = true;
        } else if sets.is_some() {
            let mut body = column![].spacing(row_gap);
            if let Some(sets) = sets {
                body = body.push(sets);
            }
            if let Some(form) = action_form {
                body = body.push(form.map(Message::Field));
            }
            content = content.push(myxstream_widgets::fields::editor_section(
                "ActionZone",
                "actionSection_0".to_owned(),
                "actionSectionHeader_0".to_owned(),
                "actionSectionContent_0".to_owned(),
                "Settings".to_owned(),
                body,
                true,
                skin,
            ));
            has_section = true;
        } else if let Some(form) = action_form {
            content = content.push(form.map(Message::Field));
            has_section = true;
        }
        // Delay and Audio condition take no container delays.
        if self.delays_enabled && child.takes_delays {
            let press_id = ids::press_release();
            let after_id = ids::after();
            // The two steppers sit in the Settings grid's columns, so both
            // zones end on one right edge.
            let mut timing = column![myxstream_widgets::fields::field_pair(
                column![
                    OmSectionLabel::new("Press to release", skin)
                        .caption()
                        .object_name("routePressReleaseLabel"),
                    OmNumberField::new(f64::from(child.press_release_ms), skin)
                        .app(true)
                        .rules(delay_rules())
                        .suffix(" ms")
                        .accessible_name("Press to release")
                        .object_name("routePressRelease")
                        .focus(press_id.clone(), focus.is_focused(&press_id)) // clone: focus styling borrows the id after the field owns it.
                        .ring_visible(focus.shows_ring(&press_id))
                        .on_focus(Message::Focus(press_id))
                        .width(Length::Fill)
                        .on_change(Message::PressRelease),
                ]
                .spacing(label_gap),
                column![
                    OmSectionLabel::new("Delay after", skin)
                        .caption()
                        .object_name("routeDelayAfterLabel"),
                    OmNumberField::new(f64::from(child.after_ms), skin)
                        .app(true)
                        .rules(delay_rules())
                        .suffix(" ms")
                        .accessible_name("Delay after")
                        .object_name("routeDelayAfter")
                        .focus(after_id.clone(), focus.is_focused(&after_id)) // clone: focus styling borrows the id after the field owns it.
                        .ring_visible(focus.shows_ring(&after_id))
                        .on_focus(Message::Focus(after_id))
                        .width(Length::Fill)
                        .on_change(Message::After),
                ]
                .spacing(label_gap),
                skin,
            )]
            .spacing(label_gap);
            // The last step of the list it runs in: a Switch's First press
            // list ends before the Second press list starts.
            let last_in_list = !self
                .children
                .iter()
                .skip(self.selected + 1)
                .any(|other| other.list == child.list);
            if last_in_list {
                timing = timing.push(
                    OmText::new("Not applied after the last action.", skin)
                        .role(TextRole::BodySmall)
                        .wrap(Wrap::Word)
                        .width(Length::Fill)
                        .object_name("routeTimingHelper"),
                );
            }
            content = content.push(myxstream_widgets::fields::editor_section(
                "ActionZone",
                "containerChildTimingZone".to_owned(),
                "containerChildTimingZoneHeader".to_owned(),
                "containerChildTimingZoneContent".to_owned(),
                "Timing".to_owned(),
                timing,
                !has_section,
                skin,
            ));
        }
        content.into()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StateOwnership {
    #[default]
    NotOwned,
    Owned,
}

fn delay_rules() -> NumberRules {
    NumberRules {
        minimum: 0.0,
        maximum: 1000.0,
        step: 100.0,
        decimals: Some(0),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the rounded value is clamped to the u32 subset 0..=1000"
)]
fn delay(value: f64) -> u32 {
    value.round().clamp(0.0, 1000.0) as u32
}

#[cfg(test)]
mod tests;
