//! Installed list and shared row controls.

use std::borrow::Cow;

use iced::widget::{column, container, row};
use iced::{Alignment, Element, Length};
use myxstream_core::skin::IconSet;
use myxstream_ipc::dto::plugin::installed::{Plugin, Runtime, capability_line};
use myxstream_widgets::audio::{ChannelIconSpec, XChannelIcon};
use myxstream_widgets::deck::FaceImage;
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::icons::BundledIcons;
use myxstream_widgets::om::{ButtonVariant, OmButton, OmDivider, OmImage, OmScrollView, OmSwitch};
use myxstream_widgets::text::{OmText, TextRole, Wrap};

use super::{Event, State, UNAVAILABLE, can_restart, ids};
use crate::app::ViewCtx;

impl State {
    pub fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Event> {
        let skin = ctx.skin;
        let inventory = ctx.deck.plugins();
        let unavailable = if ctx.deck.handle().is_none() {
            Some(UNAVAILABLE)
        } else if let Some(error) = inventory.error.as_deref() {
            Some(error)
        } else if !inventory.loaded {
            Some("Loading installed plugins…")
        } else {
            None
        };
        let mut rows = column![].spacing(skin.metrics().space(10.0));
        if let Some(unavailable) = unavailable {
            rows = rows.push(OmText::new(unavailable, skin).wrap(Wrap::Word));
        } else {
            let ready = self.ready(ctx.deck).is_some();
            rows = rows.push(action(
                ctx,
                "Install plugin…",
                ids::CHOOSE,
                ButtonVariant::Primary,
                ready,
                Event::Choose,
            ));
            if let Some(error) = self.error() {
                rows = rows.push(OmText::new(error, skin).wrap(Wrap::Word));
            }
            if let Some(path) = self.failed_log.as_deref() {
                rows = rows
                    .push(OmText::new(
                        "The desktop could not open the plugin log.",
                        skin,
                    ))
                    .push(OmText::new(path, skin).wrap(Wrap::WordOrGlyph))
                    .push(action(
                        ctx,
                        "Copy path",
                        ids::COPY_LOG_PATH,
                        ButtonVariant::Secondary,
                        true,
                        Event::CopyLogPath,
                    ));
            }
            if inventory.packages.is_empty() {
                rows = rows
                    .push(OmText::new("No installed plugins.", skin).object_name(ids::EMPTY_LIST));
            }
            let mut packages = inventory
                .packages
                .iter()
                .map(|plugin| (plugin.name.to_lowercase(), plugin))
                .collect::<Vec<_>>();
            packages.sort_by(|(name, plugin), (other_name, other)| {
                (name, &plugin.id).cmp(&(other_name, &other.id))
            });
            for (_, plugin) in packages {
                rows = rows
                    .push(OmDivider::new(skin))
                    .push(self.plugin_row(plugin, ready, ctx));
            }
        }
        OmScrollView::new(container(rows).padding(skin.metrics().space(16.0)), skin)
            .focus_reveal_id("settingsPluginsListScroll")
            .into()
    }

    fn plugin_row<'a>(
        &self,
        plugin: &'a Plugin,
        ready: bool,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let (state, prefix) = if plugin.enabled {
            ("Enabled", ids::DISABLE)
        } else {
            ("Disabled", ids::ENABLE)
        };
        let switch_id = format!("{prefix}:{}", plugin.id);
        let focus = FocusId(switch_id.clone()); // clone: widget and focus share the identifier.
        let toggle = OmSwitch::new(plugin.enabled, skin)
            .small(true)
            .object_name(switch_id)
            .accessible_name(plugin.name.as_str())
            .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the ring still queries this focus id.
            .ring_visible(ctx.focus.shows_ring(&focus))
            .enabled_action(ready)
            .on_toggle(move |checked| Event::Enable(plugin.id.clone(), checked)); // clone: the event owns the selected plugin id.
        let mut buttons = row![
            row![toggle, OmText::new(state, skin).role(TextRole::BodySmall)]
                .spacing(skin.metrics().space(6.0))
                .align_y(Alignment::Center)
        ]
        .align_y(Alignment::Center)
        .spacing(skin.metrics().space(8.0));
        if can_restart(plugin) {
            buttons = buttons.push(action(
                ctx,
                "Restart",
                format!("{}:{}", ids::RESTART, plugin.id),
                ButtonVariant::Outline,
                ready,
                Event::Restart(plugin.id.clone()), // clone: the event owns the selected plugin id.
            ));
        }
        if plugin.log_file.is_some() {
            buttons = buttons.push(action(
                ctx,
                "Open log",
                format!("{}:{}", ids::OPEN_LOG, plugin.id),
                ButtonVariant::Outline,
                ready && !self.opening_logs.contains_key(&plugin.id),
                Event::OpenLog(plugin.id.clone()), // clone: the event owns the selected plugin id.
            ));
        }
        buttons = buttons.push(action(
            ctx,
            "Remove…",
            format!("{}:{}", ids::REMOVE, plugin.id),
            ButtonVariant::Outline,
            ready,
            Event::Preview(plugin.id.clone()), // clone: the event owns the selected plugin id.
        ));
        let mut identity = column![
            OmText::new(plugin.name.as_str(), skin)
                .bold()
                .wrap(Wrap::Word)
                .object_name(format!("{}{}", ids::ROW_PREFIX, plugin.id)),
            secondary(
                format!(
                    "{} · {} · {}",
                    plugin.author,
                    plugin.version,
                    runtime(plugin.runtime)
                ),
                ctx
            ),
            OmText::new(plugin.status.label(), skin).wrap(Wrap::Word),
        ]
        .spacing(skin.metrics().space(4.0))
        .width(Length::Fill);
        if let Some(failure) = plugin.failure.as_deref() {
            identity = identity.push(secondary(failure, ctx));
        }
        for line in [
            capability_line(plugin.unprovided_capabilities.as_slice(), false),
            capability_line(plugin.used_unprovided_capabilities.as_slice(), true),
        ]
        .into_iter()
        .flatten()
        {
            identity = identity.push(secondary(line, ctx));
        }
        column![
            row![
                icon(
                    ctx.deck
                        .plugins()
                        .icons
                        .get(&plugin.id)
                        .map(std::sync::Arc::as_ref),
                    ctx,
                    &self.icons
                ),
                identity
            ]
            .align_y(Alignment::Start)
            .spacing(skin.metrics().space(12.0)),
            buttons.wrap()
        ]
        .spacing(skin.metrics().space(6.0))
        .into()
    }
}

pub(super) const fn runtime(runtime: Runtime) -> &'static str {
    match runtime {
        Runtime::Native => "Native",
        Runtime::Node => "Node.js",
        Runtime::Unsupported => "Unsupported",
    }
}

pub(super) fn icon<'a>(
    face: Option<&FaceImage>,
    ctx: &ViewCtx<'a>,
    icons: &BundledIcons,
) -> Element<'a, Event> {
    let skin = ctx.skin;
    let side = skin.controls().height_app;
    if let Some(face) = face {
        return OmImage::new(face.whole_handle(), "Plugin icon")
            .object_name("pluginThumbnail")
            .width(side)
            .height(side)
            .into();
    }
    let fallback: Element<'_, myxstream_widgets::audio::IconActivated> = XChannelIcon::sized(
        ChannelIconSpec {
            set: IconSet::Channel,
            icon: "system",
            role: "textSecondary",
            letter: "",
        },
        side,
        skin,
        icons,
    )
    .interactive(false)
    .object_name("pluginNeutralIcon")
    .into();
    fallback.map(|_| Event::Cancel)
}

pub(super) fn secondary<'a>(label: impl Into<Cow<'a, str>>, ctx: &ViewCtx<'a>) -> OmText<'a> {
    OmText::new(label, ctx.skin)
        .role(TextRole::BodySmall)
        .color(ctx.skin.roles().text_secondary)
        .wrap(Wrap::Word)
}

pub(super) fn action<'a>(
    ctx: &ViewCtx<'a>,
    label: &'static str,
    id: impl Into<String>,
    variant: ButtonVariant,
    enabled: bool,
    event: Event,
) -> OmButton<'a, Event> {
    let id = id.into();
    let focus = FocusId(id.clone()); // clone: widget and focus share the identifier.
    OmButton::new(label, ctx.skin)
        .compact(true)
        .variant(variant)
        .enabled_action(enabled)
        .object_name(id)
        .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the ring still queries this focus id.
        .ring_visible(ctx.focus.shows_ring(&focus))
        .on_press(event)
}
