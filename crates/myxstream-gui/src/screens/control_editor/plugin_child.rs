//! The Plugin zone of a container child's Action tab.

use iced::widget::column;
use iced::{Element, Length};
use myxstream_ipc::dto::deck::layout::NestedControlSpec;
use myxstream_widgets::om::OmButton;
use myxstream_widgets::text::{OmText, TextRole, Wrap};

use super::{ViewCtx, focus, plugin_action_for_ref, route_sheet};

/// The Plugin zone of a selected child whose plugin is in the catalogue:
/// `Configure action…`, which opens the plugin's Property Inspector for the
/// child's own context, over the plugin's line. A plugin child renders no
/// schema, so this zone stands where the Settings zone would.
pub(super) fn zone<'a>(
    child: &'a NestedControlSpec,
    ctx: &ViewCtx<'a>,
) -> Option<Element<'a, route_sheet::Message>> {
    let catalog = ctx.deck.plugins().catalog.as_ref()?;
    let provider = catalog
        .get()
        .plugins
        .as_slice()
        .iter()
        .find(|provider| provider.get().plugin == child.action.plugin)?
        .get();
    let action = plugin_action_for_ref(&child.action, Some(catalog))?;
    let eligible = ctx.deck.model().is_connected() && action.property_inspector;
    if let Some(area) =
        crate::inspector::live_configuration(ctx, route_sheet::Message::LiveConfiguration)
    {
        return Some(area);
    }
    let id = focus("configure-plugin");
    let button = OmButton::new("Configure action…", ctx.skin)
        .object_name("containerChildConfigurePlugin")
        .enabled_action(eligible)
        // clone: the button owns its focus id while the view still queries it.
        .focus(id.clone(), ctx.focus.is_focused(&id))
        .ring_visible(ctx.focus.shows_ring(&id))
        .width(Length::Fill)
        .on_press(route_sheet::Message::ConfigurePlugin);
    let content = column![
        button,
        OmText::new(
            format!(
                "{} configures this action in its own window. The action runs when the plugin is running.",
                provider.name.as_str()
            ),
            ctx.skin,
        )
        .role(TextRole::BodySmall)
        .wrap(Wrap::Word)
        .object_name("containerChildPluginHelp"),
    ]
    .spacing(ctx.skin.metrics().space(6.0));
    Some(content.into())
}
