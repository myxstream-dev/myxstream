//! Provider lookup and profile state policy.

use super::{
    ActionAvailability, ActionProvider, Arc, BTreeMap, BTreeSet, Controller, StateMemoryScope,
    action_controller, controller_key,
};

pub(in super::super) struct ProviderIndex {
    pub(in super::super) actions: BTreeMap<(String, String), Arc<dyn ActionProvider>>,
    /// The last state index of every action whose provider declares
    /// [`StateMemoryScope::ActiveProfile`]: its declared state count less one.
    profile_state_actions: BTreeMap<String, BTreeMap<String, ProfileStatePolicy>>,
    multi_action_actions: BTreeSet<(String, String, u8)>,
    /// Each built-in container's declared child controller, as the
    /// engine's edit-time rule reads it.
    container_controllers: BTreeMap<(String, String), Controller>,
    providers: Vec<Arc<dyn ActionProvider>>,
    /// The installed-package view, so a plugin child whose installation is
    /// not running still counts as present. Without
    /// it only attached SDK actions are present.
    installed: Option<Arc<ActionAvailability>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) struct ProfileStatePolicy {
    pub(in super::super) last: u16,
    pub(in super::super) reset_on_binding_change: bool,
}

impl std::fmt::Debug for ProviderIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderIndex")
            .field("actions", &self.actions.len())
            .field(
                "profile_state_actions",
                &self
                    .profile_state_actions
                    .values()
                    .map(BTreeMap::len)
                    .sum::<usize>(),
            )
            .field("multi_action_actions", &self.multi_action_actions.len())
            .field("container_controllers", &self.container_controllers.len())
            .field("providers", &self.providers.len())
            .field("installed", &self.installed.is_some())
            .finish()
    }
}

impl ProviderIndex {
    pub(in super::super) fn new(providers: Vec<Arc<dyn ActionProvider>>) -> Self {
        let mut actions = BTreeMap::new();
        let mut profile_state_actions = BTreeMap::<_, BTreeMap<_, _>>::new();
        let mut multi_action_actions = BTreeSet::new();
        let mut container_controllers = BTreeMap::new();
        for provider in &providers {
            for manifest in &provider.describe().manifests {
                for action in &manifest.actions {
                    if let Some(identity) = provider.authoring_action_id(manifest, action) {
                        if provider.state_memory_scope(&identity) == StateMemoryScope::ActiveProfile
                        {
                            profile_state_actions
                                .entry(identity.plugin.as_str().to_owned())
                                .or_default()
                                .insert(
                                    identity.action.as_str().to_owned(),
                                    ProfileStatePolicy {
                                        last: u16::try_from(action.states.len().saturating_sub(1))
                                            .unwrap_or(u16::MAX),
                                        reset_on_binding_change: provider
                                            .reset_state_memory_on_binding_change(&identity),
                                    },
                                );
                        }
                        if provider.id().as_str() == myxstream_plugins::sdk_provider::PROVIDER_ID
                            && action.supported_in_multi_actions
                        {
                            for controller in &action.controllers {
                                multi_action_actions.insert((
                                    identity.plugin.as_str().to_owned(),
                                    identity.action.as_str().to_owned(),
                                    controller_key(*controller),
                                ));
                            }
                        }
                        if identity.plugin.as_str()
                            == myxstream_actions_builtin::manifests::ids::PROVIDER
                            && let Some(children) = action
                                .extension
                                .as_ref()
                                .and_then(|extension| extension.children.as_ref())
                        {
                            container_controllers.insert(
                                (
                                    identity.plugin.as_str().to_owned(),
                                    identity.action.as_str().to_owned(),
                                ),
                                children.controller,
                            );
                        }
                        actions.insert(
                            (
                                identity.plugin.as_str().to_owned(),
                                identity.action.as_str().to_owned(),
                            ),
                            Arc::clone(provider), // clone: every indexed action shares its provider actor.
                        );
                    }
                }
            }
        }
        Self {
            actions,
            profile_state_actions,
            multi_action_actions,
            container_controllers,
            providers,
            installed: None,
        }
    }

    /// Adds the installed-package view the renderer already shares.
    pub(in super::super) fn with_installed(mut self, installed: Arc<ActionAvailability>) -> Self {
        self.installed = Some(installed);
        self
    }

    pub(in super::super) fn find(
        &self,
        control: &myxstream_deck_model::codec::deck_state::Control,
    ) -> Option<Arc<dyn ActionProvider>> {
        if self
            .installed
            .as_ref()
            .is_some_and(|installed| installed.is_unavailable(control))
        {
            return None;
        }
        self.find_stored(control)
    }

    pub(in super::super) fn find_stored(
        &self,
        control: &myxstream_deck_model::codec::deck_state::Control,
    ) -> Option<Arc<dyn ActionProvider>> {
        if control.invalid_in_tree().is_some() {
            return None;
        }
        self.actions
            .get(&(
                control.action.plugin.as_str().to_owned(),
                control.action.uuid.as_str().to_owned(),
            ))
            .map(Arc::clone) // clone: dispatch retains the provider outside the registry borrow.
    }

    pub(in super::super) fn context_memory_providers(&self) -> Vec<Arc<dyn ActionProvider>> {
        self.providers
            .iter()
            .filter(|provider| provider.has_context_memory())
            .map(Arc::clone) // clone: the lifecycle synchronisation owns provider handles across awaits.
            .collect()
    }

    /// The last state index `control` keeps across pages of the active
    /// profile, when its provider declares that memory.
    pub(in super::super) fn profile_state_policy(
        &self,
        control: &myxstream_deck_model::codec::deck_state::Control,
    ) -> Option<ProfileStatePolicy> {
        self.profile_state_actions
            .get(control.action.plugin.as_str())?
            .get(control.action.uuid.as_str())
            .copied()
    }

    /// The child controller `control` declares when it is a built-in
    /// container.
    pub(in super::super) fn container_controller(
        &self,
        control: &myxstream_deck_model::codec::deck_state::Control,
    ) -> Option<Controller> {
        self.container_controllers
            .get(&(
                control.action.plugin.as_str().to_owned(),
                control.action.uuid.as_str().to_owned(),
            ))
            .copied()
    }

    /// The running SDK provider of a plugin `control` held by a container
    /// whose children use `container`: the child is stored on that
    /// controller, and its attached action is admitted there and has not
    /// opted out of containers.
    pub(in super::super) fn find_multi_action(
        &self,
        control: &myxstream_deck_model::codec::deck_state::Control,
        container: Controller,
    ) -> Option<Arc<dyn ActionProvider>> {
        if control.invalid_in_tree().is_some()
            || action_controller(control.controller) != container
            || self
                .installed
                .as_ref()
                .is_some_and(|installed| installed.is_unavailable(control))
        {
            return None;
        }
        let key = (
            control.action.plugin.as_str().to_owned(),
            control.action.uuid.as_str().to_owned(),
        );
        self.multi_action_actions
            .contains(&(
                // clone: the temporary lookup key owns the provider component.
                key.0.clone(),
                // clone: the temporary lookup key owns the action component.
                key.1.clone(),
                controller_key(container),
            ))
            .then(|| self.actions.get(&key).map(Arc::clone))
            .flatten()
    }

    /// Whether a plugin `control` is a step of its container rather than a
    /// missing one: its plugin runs it, or its
    /// package is installed and the child is eligible. An installed child
    /// with no running plugin gets no context, so its press fails.
    pub(in super::super) fn is_container_child(
        &self,
        control: &myxstream_deck_model::codec::deck_state::Control,
        container: Controller,
    ) -> bool {
        self.find_multi_action(control, container).is_some()
            || self
                .installed
                .as_ref()
                .is_some_and(|installed| installed.is_installed_container_child(control, container))
    }

    pub(in super::super) fn providers(&self) -> &[Arc<dyn ActionProvider>] {
        &self.providers
    }
}
