//! The page view, browser navigation policy and GTK menu and dialogue hooks.

use std::cell::Cell;

use gtk::gio;
use gtk::prelude::*;
use myxstream_ipc::dto::plugin::inspector::PageUrl;
use webkit2gtk::{
    ContextMenuAction, ContextMenuExt as _, ContextMenuItem, EditorStateExt as _,
    HitTestResultExt as _, LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt,
    PolicyDecision, PolicyDecisionExt as _, PolicyDecisionType, ResponsePolicyDecision,
    ResponsePolicyDecisionExt as _, SettingsExt as _, URIRequestExt as _,
    UserContentInjectedFrames, UserContentManager, UserContentManagerExt as _, UserScript,
    UserScriptInjectionTime, UserStyleLevel, UserStyleSheet, WebContext, WebView, WebViewExt as _,
};

use super::dialogs::{LocalEvent, LocalSender};
use super::{LoopEvent, PageEvents};
use crate::menu::{self, EditorFlags, MenuAction, MenuEntry};
use crate::protocol;

/// The session page in its own `WebKit` context.
pub fn page_view(
    context: &WebContext,
    proxy: &PageEvents,
    local: &LocalSender,
    inspector_path: &str,
    theme_css: Option<&str>,
    sdk_port: u16,
) -> WebView {
    let scripts = UserContentManager::new();
    scripts.add_script(&UserScript::new(
        &crate::shim::drain_hook(sdk_port),
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
        &[],
        &[],
    ));
    if let Some(css) = theme_css {
        scripts.add_style_sheet(&UserStyleSheet::new(
            css,
            UserContentInjectedFrames::AllFrames,
            UserStyleLevel::User,
            &[],
            &[],
        ));
    }
    let view = WebView::builder()
        .web_context(context)
        .user_content_manager(&scripts)
        .settings(&page_settings())
        .build();
    view.set_cors_allowlist(&["http://*/*", "https://*/*"]);
    connect_page_policy(&view, proxy, inspector_path);
    connect_context_menu(&view);
    connect_dialogs(&view, local);
    view
}

fn page_settings() -> webkit2gtk::Settings {
    let settings = webkit2gtk::Settings::new();
    settings.set_enable_javascript(true);
    settings.set_javascript_can_open_windows_automatically(true);
    settings.set_javascript_can_access_clipboard(false);
    settings.set_allow_file_access_from_file_urls(false);
    settings.set_allow_universal_access_from_file_urls(false);
    settings.set_enable_fullscreen(false);
    settings.set_enable_developer_extras(false);
    settings.set_enable_back_forward_navigation_gestures(false);
    settings
}

/// Navigation, popups, the main frame's document and downloads by
/// response, permissions, fullscreen, printing and the session document's
/// load outcome.
fn connect_page_policy(view: &WebView, proxy: &PageEvents, inspector_path: &str) {
    // clone: the policy callback posts blocked events.
    let policy_proxy = proxy.clone();
    let policy_path = inspector_path.to_owned();
    view.connect_decide_policy(move |_, decision, kind| match kind {
        PolicyDecisionType::NavigationAction | PolicyDecisionType::NewWindowAction => {
            let popup = kind == PolicyDecisionType::NewWindowAction;
            let uri = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(NavigationPolicyDecisionExt::navigation_action)
                .and_then(|action| action.request())
                .and_then(|request| request.uri())
                .map(|uri| uri.to_string())
                .unwrap_or_default();
            match navigation(uri, popup) {
                Navigation::Inside => decision.use_(),
                Navigation::Desktop(url) => {
                    decision.ignore();
                    policy_proxy.post(LoopEvent::OpenUrl(url));
                }
                Navigation::Refuse => {
                    if popup {
                        tracing::debug!("package-local inspector pop-up refused");
                    }
                    decision.ignore();
                    policy_proxy.post(LoopEvent::Blocked);
                }
            }
            true
        }
        PolicyDecisionType::Response => response_policy(decision, &policy_path, &policy_proxy),
        _ => false,
    });
    // Some script pop-ups go through Create before a policy decision.
    // clone: the creation callback posts the browser request.
    let create_proxy = proxy.clone();
    view.connect_create(move |_, action| {
        let uri = action
            .request()
            .and_then(|request| request.uri())
            .map(|uri| uri.to_string());
        if let Some(Navigation::Desktop(url)) = uri.map(|uri| navigation(uri, true)) {
            create_proxy.post(LoopEvent::OpenUrl(url));
        } else {
            tracing::debug!("package-local inspector pop-up refused");
            create_proxy.post(LoopEvent::Blocked);
        }
        None
    });
    view.connect_enter_fullscreen(|_| true);
    view.connect_print(|_, _| true);

    let session_path = inspector_path.to_owned();
    // clone: the load callback posts document events.
    let load_proxy = proxy.clone();
    // Whether the main frame's current load committed the session document:
    // a stopped or refused load also ends in `Finished`, on the session URL,
    // and must not report the document loaded again.
    let committed = Cell::new(false);
    view.connect_load_changed(move |view, event| {
        let uri = view.uri().map(|uri| uri.to_string()).unwrap_or_default();
        let session = protocol::is_session_url(&uri, &session_path);
        match event {
            LoadEvent::Started => committed.set(false),
            // The main-frame rule: the session URL is the only document this view may show.
            LoadEvent::Committed if !session => {
                view.stop_loading();
                load_proxy.post(LoopEvent::Blocked);
                load_proxy.post(LoopEvent::Escaped);
            }
            LoadEvent::Committed => committed.set(true),
            LoadEvent::Finished if committed.replace(false) && session => {
                load_proxy.post(LoopEvent::DocumentLoaded);
            }
            _ => {}
        }
    });
    let failed_path = inspector_path.to_owned();
    // clone: the failure callback posts document events.
    let failed_proxy = proxy.clone();
    view.connect_load_failed(move |_, _, uri, error| {
        let interrupted = error.matches(webkit2gtk::NetworkError::Cancelled)
            || error.matches(webkit2gtk::PolicyError::FrameLoadInterruptedByPolicyChange);
        if !interrupted {
            if protocol::is_session_url(uri, &failed_path) {
                failed_proxy.post(LoopEvent::DocumentFailed);
            } else if let Some(url) = http_destination(uri) {
                // An unreachable main-document destination has no response decision.
                failed_proxy.post(LoopEvent::OpenUrl(url));
            }
        }
        // No WebKit error page (`errorPageEnabled: false`).
        true
    });
}

/// Only the response decision identifies the main frame. Navigation actions
/// also fire for subframes, which can show remote documents in the view.
fn response_policy(decision: &PolicyDecision, inspector_path: &str, proxy: &PageEvents) -> bool {
    let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
        return false;
    };
    let uri = response.request().and_then(|request| request.uri());
    let foreign_main = response.is_main_frame_main_resource()
        && !uri
            .as_ref()
            .is_some_and(|uri| protocol::is_session_url(uri, inspector_path));
    if !foreign_main && response.is_mime_type_supported() {
        return false;
    }
    decision.ignore();
    if foreign_main && let Some(url) = uri.and_then(|uri| http_destination(uri.as_str())) {
        proxy.post(LoopEvent::OpenUrl(url));
    } else {
        proxy.post(LoopEvent::Blocked);
    }
    true
}

#[derive(Debug, Eq, PartialEq)]
enum Navigation {
    Inside,
    Desktop(PageUrl),
    Refuse,
}

/// Package and inline URLs stay in the engine. Foreign URLs go to the
/// desktop opener without ever replacing the manifest document.
fn navigation(uri: String, popup: bool) -> Navigation {
    let scheme = uri.split_once(':').map_or("", |(scheme, _)| scheme);
    let wait_for_response = !popup && is_http(scheme);
    if scheme.eq_ignore_ascii_case(protocol::SCHEME) {
        let own = protocol::parse_package_url(&uri).is_some_and(|url| url.host == protocol::HOST);
        return if own && !popup {
            Navigation::Inside
        } else {
            Navigation::Refuse
        };
    }
    if scheme.eq_ignore_ascii_case("data")
        || scheme.eq_ignore_ascii_case("blob")
        || scheme.eq_ignore_ascii_case("javascript")
        || scheme.eq_ignore_ascii_case("about")
    {
        return if popup {
            Navigation::Refuse
        } else {
            Navigation::Inside
        };
    }
    match PageUrl::new(uri) {
        Some(_) if wait_for_response => Navigation::Inside,
        Some(url) => Navigation::Desktop(url),
        None => Navigation::Refuse,
    }
}

fn is_http(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

fn http_destination(uri: &str) -> Option<PageUrl> {
    let (scheme, _) = uri.split_once(':')?;
    is_http(scheme)
        .then_some(uri)
        .and_then(|uri| PageUrl::new(uri.to_owned()))
}

/// The editable-field menu, nothing elsewhere.
fn connect_context_menu(view: &WebView) {
    view.connect_context_menu(|view, context_menu, _event, hit| {
        if !menu::shows_menu(hit.context_is_editable()) {
            return true;
        }
        let flags = view
            .editor_state()
            .map(|state| EditorFlags {
                undo: state.is_undo_available(),
                redo: state.is_redo_available(),
                cut: state.is_cut_available(),
                copy: state.is_copy_available(),
                paste: state.is_paste_available(),
            })
            .unwrap_or_default();
        context_menu.remove_all();
        for entry in menu::editable_menu(flags) {
            context_menu.append(&menu_item(view, entry));
        }
        false
    });
}

fn menu_item(view: &WebView, entry: MenuEntry) -> ContextMenuItem {
    let MenuEntry::Item {
        label,
        action,
        enabled,
    } = entry
    else {
        return ContextMenuItem::new_separator();
    };
    let stock = match action {
        MenuAction::Cut => Some(ContextMenuAction::Cut),
        MenuAction::Copy => Some(ContextMenuAction::Copy),
        MenuAction::Paste => Some(ContextMenuAction::Paste),
        MenuAction::PasteAsPlainText => Some(ContextMenuAction::PasteAsPlainText),
        MenuAction::SelectAll => Some(ContextMenuAction::SelectAll),
        MenuAction::Undo | MenuAction::Redo => None,
    };
    if let (Some(stock), true) = (stock, enabled) {
        return ContextMenuItem::from_stock_action_with_label(stock, label);
    }
    // Undo/Redo have no WebKitGTK stock action: they run the editing
    // command. A disabled entry is inert.
    let (name, command) = match action {
        MenuAction::Undo => ("undo", Some("Undo")),
        MenuAction::Redo => ("redo", Some("Redo")),
        MenuAction::Cut => ("cut", None),
        MenuAction::Copy => ("copy", None),
        MenuAction::Paste => ("paste", None),
        MenuAction::PasteAsPlainText => ("paste-as-plain-text", None),
        MenuAction::SelectAll => ("select-all", None),
    };
    let gaction = gio::SimpleAction::new(name, None);
    gaction.set_enabled(enabled && command.is_some());
    if let Some(command) = command {
        // clone: the action runs the command on this view (a GObject ref).
        let target = view.clone();
        gaction.connect_activate(move |_, _| target.execute_editing_command(command));
    }
    ContextMenuItem::from_gaction(&gaction, label, None)
}

/// The dialogue signals: each request is referenced and handed to the loop,
/// which shows it without blocking (`dialogs`).
fn connect_dialogs(view: &WebView, local: &LocalSender) {
    // clone: each signal owns a sender to the loop.
    let script = local.clone();
    view.connect_script_dialog(move |_, dialog| {
        // clone: a `webkit_script_dialog_ref`, kept for later completion.
        script.send(LocalEvent::Script(dialog.clone()));
        true
    });
    // clone: as above.
    let file = local.clone();
    view.connect_run_file_chooser(move |_, request| {
        // clone: a GObject reference to the request.
        file.send(LocalEvent::FileChooser(request.clone()));
        true
    });
    // clone: as above.
    let colour = local.clone();
    view.connect_run_color_chooser(move |_, request| {
        // clone: a GObject reference to the request.
        colour.send(LocalEvent::ColourChooser(request.clone()));
        true
    });
}

#[cfg(test)]
mod policy_tests;
