//! The registry mirror: nodes, clients, links, ports, devices
//! and metadata, kept current from [`GraphEvent`]s, and the read-only graph
//! queries answered from it.
//!
//! The queries keep the selection rules and output order (registry id
//! order, which is `pw-dump` order).

use std::collections::{BTreeMap, BTreeSet};

use myxstream_mixer::backend::{AppStream, DeviceIdentity};
use myxstream_mixer::gain::StereoGain;

use super::event::{GraphEvent, ObjectKind, Props, PropsParam};

/// The managed marker every node myXstream defines carries; the
/// stream queries also exclude product-generated playback, such as the test
/// click, whose node or client carries it.
const MANAGED_KEY: &str = "myxstream.managed";
/// The managed node-name prefix.
pub(crate) const MANAGED_PREFIX: &str = myxstream_mixer::backend::MANAGED_NODE_PREFIX;
const AUDIO_SINK: &str = "Audio/Sink";
const AUDIO_SOURCE: &str = "Audio/Source";
const STREAM_OUTPUT: &str = "Stream/Output/Audio";
/// The metadata object holding the default devices and stream targets.
pub(crate) const DEFAULT_METADATA: &str = "default";
/// The metadata object holding the graph clock.
const SETTINGS_METADATA: &str = "settings";
pub(crate) const DEFAULT_SINK_KEY: &str = "default.audio.sink";
pub(crate) const CONFIGURED_DEFAULT_SINK_KEY: &str = "default.configured.audio.sink";

/// One node as the mirror holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NodeEntry {
    /// The global props until the first info event, then the full info props.
    pub props: Props,
    /// Whether an info event has arrived. Queries see only such nodes, as
    /// `pw-dump` lists only objects whose info it has.
    pub info_seen: bool,
    /// The accumulated state from the node's partial `Props` param entries.
    pub last_props: Option<PropsParam>,
}

impl NodeEntry {
    fn prop(&self, key: &str) -> Option<&str> {
        self.props.get(key).map(String::as_str)
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.prop("node.name")
    }

    pub(crate) fn media_class(&self) -> Option<&str> {
        self.prop("media.class")
    }

    /// Compared as text, `"1"`.
    pub(crate) fn managed(&self) -> bool {
        self.prop(MANAGED_KEY) == Some("1")
    }

    pub(crate) fn serial(&self) -> Option<&str> {
        self.prop("object.serial")
    }

    fn client_id(&self) -> Option<u32> {
        self.prop("client.id").and_then(|value| value.parse().ok())
    }

    /// An unmanaged `Audio/Sink` (`ListSinks`, `PhysicalIdentity`).
    pub(crate) fn is_physical_sink(&self) -> bool {
        self.media_class() == Some(AUDIO_SINK) && !self.managed()
    }

    /// The managed sink to which applications connect for one Input Channel.
    pub(crate) fn is_channel_sink(&self) -> bool {
        self.media_class() == Some(AUDIO_SINK)
            && self.managed()
            && self
                .name()
                .is_some_and(|name| name.starts_with("myxstream_in_"))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ClientEntry {
    props: Props,
}

impl ClientEntry {
    fn pid(&self) -> Option<u32> {
        self.props
            .get("application.process.id")
            .and_then(|value| value.parse().ok())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LinkEntry {
    output_node: Option<u32>,
    input_node: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct MetadataEntry {
    name: String,
    values: BTreeMap<(u32, String), String>,
}

/// A physical node row (`ListSinks` without the device state, `ListSources`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PhysicalNode {
    pub id: u32,
    pub name: String,
    pub description: String,
}

/// Object counts, logged when the mirror is first complete.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct MirrorStats {
    pub nodes: usize,
    pub clients: usize,
    pub links: usize,
    pub ports: usize,
    pub devices: usize,
    pub metadata: usize,
}

/// `(id, node.name)` rows, used for change detection.
pub(crate) type NameRows = Vec<(u32, String)>;

/// What one event changed, so the control state can publish coalesced events.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Changed {
    /// A node, client or link appeared, disappeared or changed its props.
    pub graph: bool,
    /// A metadata value changed.
    pub metadata: bool,
    /// A node's `Props` param changed; the node's id.
    pub props_of: Option<u32>,
    /// A node's `volume` or `channelVolumes` changed from its previous
    /// `Props` value; a node's first level-bearing value is not
    /// a change.
    pub gain_of: Option<u32>,
}

/// The registry mirror.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mirror {
    nodes: BTreeMap<u32, NodeEntry>,
    clients: BTreeMap<u32, ClientEntry>,
    links: BTreeMap<u32, LinkEntry>,
    /// Port ids only: ports are counted, never queried (`stats`).
    ports: BTreeSet<u32>,
    devices: BTreeMap<u32, Props>,
    metadata: BTreeMap<u32, MetadataEntry>,
}

fn parse_u32(props: &Props, key: &str) -> Option<u32> {
    props.get(key).and_then(|value| value.parse().ok())
}

impl Mirror {
    /// Apply one graph event. Events that are not registry state (done,
    /// errors, core loss) change nothing.
    pub(crate) fn apply(&mut self, event: &GraphEvent) -> Changed {
        let mut changed = Changed::default();
        match event {
            GraphEvent::Global { id, kind, props } => {
                changed.graph = self.add_global(*id, *kind, props);
            }
            GraphEvent::GlobalRemoved { id } => {
                let node_was_visible = self.nodes.get(id).is_some_and(|node| node.info_seen);
                let other = self.clients.contains_key(id) || self.links.contains_key(id);
                let metadata = self.metadata.contains_key(id);
                self.remove(*id);
                changed.graph = node_was_visible || other;
                changed.metadata = metadata;
            }
            GraphEvent::Info { id, props } => {
                if let Some(node) = self.nodes.get_mut(id) {
                    if !node.info_seen || node.props != *props {
                        // clone: the event stays with the caller for logging and tests.
                        node.props = props.clone();
                        node.info_seen = true;
                        changed.graph = true;
                    }
                } else if let Some(client) = self.clients.get_mut(id)
                    && client.props != *props
                {
                    // clone: as above.
                    client.props = props.clone();
                    changed.graph = true;
                }
            }
            GraphEvent::LinkInfo {
                id,
                output_node,
                input_node,
            } => {
                if let Some(link) = self.links.get_mut(id) {
                    let next = LinkEntry {
                        output_node: Some(*output_node),
                        input_node: Some(*input_node),
                    };
                    changed.graph = *link != next;
                    *link = next;
                }
            }
            GraphEvent::Props { id, param } => {
                if let Some(node) = self.nodes.get_mut(id) {
                    let previous = node.last_props.as_ref();
                    let volume_changed = param.volume.is_some_and(|volume| {
                        previous.and_then(|last| last.volume) != Some(volume)
                    });
                    let channels_changed = param.channel_volumes.as_ref().is_some_and(|volumes| {
                        previous.and_then(|last| last.channel_volumes.as_ref()) != Some(volumes)
                    });
                    let mute_changed = param
                        .mute
                        .is_some_and(|mute| previous.and_then(|last| last.mute) != Some(mute));
                    let params_changed = !param.params.is_empty()
                        && previous.map(|last| &last.params) != Some(&param.params);
                    if volume_changed || channels_changed || mute_changed || params_changed {
                        changed.props_of = Some(*id);
                    }
                    if volume_changed || channels_changed {
                        changed.gain_of = Some(*id);
                    }
                    if changed.props_of.is_some() {
                        let last = node.last_props.get_or_insert_with(PropsParam::default);
                        if let Some(volume) = param.volume {
                            last.volume = Some(volume);
                        }
                        if let Some(mute) = param.mute {
                            last.mute = Some(mute);
                        }
                        if let Some(volumes) = &param.channel_volumes {
                            // clone: the mirror owns the latest level after the callback returns.
                            last.channel_volumes = Some(volumes.clone());
                        }
                        if !param.params.is_empty() {
                            // clone: the mirror owns the latest controls after the callback returns.
                            last.params.clone_from(&param.params);
                        }
                    }
                }
            }
            GraphEvent::Metadata {
                id,
                subject,
                key,
                value,
            } => {
                changed.metadata =
                    self.set_metadata(*id, *subject, key.as_deref(), value.as_deref());
            }
            GraphEvent::Latency { .. }
            | GraphEvent::Done { .. }
            | GraphEvent::Error { .. }
            | GraphEvent::CoreLost { .. } => {}
        }
        changed
    }

    /// Mirror a registry `global`; `true` when a visible object appeared. A
    /// global id is re-announced only after its removal; a repeated
    /// announcement replaces the entry. A node is visible only from its info.
    fn add_global(&mut self, id: u32, kind: ObjectKind, props: &Props) -> bool {
        self.remove(id);
        match kind {
            ObjectKind::Node => {
                self.nodes.insert(
                    id,
                    NodeEntry {
                        // clone: the event stays with the caller for logging and tests.
                        props: props.clone(),
                        ..NodeEntry::default()
                    },
                );
                false
            }
            ObjectKind::Client => {
                self.clients.insert(
                    id,
                    ClientEntry {
                        // clone: as above.
                        props: props.clone(),
                    },
                );
                true
            }
            ObjectKind::Link => {
                self.links.insert(
                    id,
                    LinkEntry {
                        output_node: parse_u32(props, "link.output.node"),
                        input_node: parse_u32(props, "link.input.node"),
                    },
                );
                true
            }
            ObjectKind::Port => {
                self.ports.insert(id);
                false
            }
            ObjectKind::Device => {
                // clone: as above.
                self.devices.insert(id, props.clone());
                false
            }
            ObjectKind::Metadata => {
                if let Some(name) = props.get("metadata.name") {
                    self.metadata.insert(
                        id,
                        MetadataEntry {
                            // clone: as above.
                            name: name.clone(),
                            values: BTreeMap::new(),
                        },
                    );
                }
                false
            }
            ObjectKind::Other => false,
        }
    }

    /// Apply a metadata `property` event; `true` when the object is mirrored.
    /// A NULL key clears the subject, or every subject for `PW_ID_ANY`; a NULL
    /// value deletes the key.
    fn set_metadata(
        &mut self,
        id: u32,
        subject: u32,
        key: Option<&str>,
        value: Option<&str>,
    ) -> bool {
        let Some(entry) = self.metadata.get_mut(&id) else {
            return false;
        };
        match (key, value) {
            (None, _) if subject == u32::MAX => entry.values.clear(),
            (None, _) => entry.values.retain(|(owner, _), _| *owner != subject),
            (Some(key), None) => {
                entry.values.remove(&(subject, key.to_owned()));
            }
            (Some(key), Some(value)) => {
                entry
                    .values
                    .insert((subject, key.to_owned()), value.to_owned());
            }
        }
        true
    }

    fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.clients.remove(&id);
        self.links.remove(&id);
        self.ports.remove(&id);
        self.devices.remove(&id);
        self.metadata.remove(&id);
    }

    /// The node with this id, whatever its state.
    pub(crate) fn node(&self, id: u32) -> Option<&NodeEntry> {
        self.nodes.get(&id)
    }

    /// Whether `id` names a node or a client, the only objects the change
    /// summaries (`node_summary`, `streams`, `device_summary`) read.
    pub(crate) fn holds_node_or_client(&self, id: u32) -> bool {
        self.nodes.contains_key(&id) || self.clients.contains_key(&id)
    }

    /// Nodes with info, in registry id order (`pw-dump` order).
    fn visible_nodes(&self) -> impl Iterator<Item = (u32, &NodeEntry)> {
        self.nodes
            .iter()
            .filter(|(_, node)| node.info_seen)
            .map(|(id, node)| (*id, node))
    }

    pub(crate) fn stats(&self) -> MirrorStats {
        MirrorStats {
            nodes: self.nodes.len(),
            clients: self.clients.len(),
            links: self.links.len(),
            ports: self.ports.len(),
            devices: self.devices.len(),
            metadata: self.metadata.len(),
        }
    }

    /// `ListSinks` rows without the `WirePlumber` state: unmanaged
    /// `Audio/Sink` nodes; a missing description is empty.
    pub(crate) fn sinks(&self) -> Vec<PhysicalNode> {
        self.visible_nodes()
            .filter(|(_, node)| node.is_physical_sink())
            .map(|(id, node)| PhysicalNode {
                id,
                name: node.name().unwrap_or_default().to_owned(),
                description: node.prop("node.description").unwrap_or_default().to_owned(),
            })
            .collect()
    }

    /// Latest effective channel amplitudes (`volume` × `channelVolumes`) of
    /// a managed Input Channel sink, with its node id.
    pub(crate) fn channel_sink_gain(&self, name: &str) -> Option<(u32, StereoGain)> {
        let (id, node) = self
            .visible_nodes()
            .find(|(_, node)| node.is_channel_sink() && node.name() == Some(name))?;
        let param = node.last_props.as_ref()?;
        let master = f64::from(param.volume.unwrap_or(1.0));
        let channels = param.channel_volumes.as_ref()?;
        let first = *channels.first()?;
        let left = f64::from(first);
        let right = f64::from(*channels.get(1).unwrap_or(&first));
        (master.is_finite()
            && left.is_finite()
            && right.is_finite()
            && master >= 0.0
            && left >= 0.0
            && right >= 0.0)
            .then_some((
                id,
                StereoGain {
                    left: master * left,
                    right: master * right,
                },
            ))
    }

    /// `ListSources`: unmanaged `Audio/Source` nodes with a parent
    /// device, a hardware capture identity and a name not ending `.monitor`;
    /// the description falls back to the name.
    pub(crate) fn sources(&self) -> Vec<PhysicalNode> {
        self.visible_nodes()
            .filter_map(|(id, node)| {
                if node.media_class() != Some(AUDIO_SOURCE)
                    || node.managed()
                    || node.prop("device.id").is_none()
                {
                    return None;
                }
                let name = node.name().filter(|name| !name.is_empty())?;
                let capture = node.prop("api.alsa.pcm.stream") == Some("capture")
                    || node
                        .prop("factory.name")
                        .is_some_and(|factory| factory.ends_with(".source"))
                    || ["bluez_input.", "alsa_input.", "v4l2_input."]
                        .iter()
                        .any(|prefix| name.starts_with(prefix));
                if !capture || name.ends_with(".monitor") {
                    return None;
                }
                let description = node
                    .prop("node.description")
                    .filter(|description| !description.is_empty())
                    .unwrap_or(name);
                Some(PhysicalNode {
                    id,
                    name: name.to_owned(),
                    description: description.to_owned(),
                })
            })
            .collect()
    }

    /// `ExistingNodes`: every `node.name`.
    pub(crate) fn existing_nodes(&self) -> BTreeSet<String> {
        self.visible_nodes()
            .filter_map(|(_, node)| node.name().map(str::to_owned))
            .collect()
    }

    /// `NodeGenerations`: `name → object.serial` for the named nodes,
    /// optionally of one media class. A later node of the same name wins.
    pub(crate) fn node_generations(
        &self,
        names: &BTreeSet<String>,
        media_class: Option<&str>,
    ) -> BTreeMap<String, String> {
        if names.is_empty() {
            return BTreeMap::new();
        }
        let mut result = BTreeMap::new();
        for (_, node) in self.visible_nodes() {
            if media_class.is_some_and(|class| node.media_class() != Some(class)) {
                continue;
            }
            if let (Some(name), Some(serial)) = (node.name(), node.serial())
                && names.contains(name)
            {
                result.insert(name.to_owned(), serial.to_owned());
            }
        }
        result
    }

    /// `LinkedSources`: for each named node, the `node.name` of the
    /// output node of the first link (registry order) whose input node it is.
    pub(crate) fn linked_sources(&self, clients: &BTreeSet<String>) -> BTreeMap<String, String> {
        let mut by_id = BTreeMap::new();
        for (id, node) in self.visible_nodes() {
            if let Some(name) = node.name()
                && clients.contains(name)
            {
                by_id.insert(id, name);
            }
        }
        let mut result = BTreeMap::new();
        if by_id.is_empty() {
            return result;
        }
        for link in self.links.values() {
            let (Some(input), Some(output)) = (link.input_node, link.output_node) else {
                continue;
            };
            let Some(client) = by_id.get(&input) else {
                continue;
            };
            if result.contains_key(*client) {
                continue;
            }
            if let Some(source) = self
                .nodes
                .get(&output)
                .filter(|node| node.info_seen)
                .and_then(NodeEntry::name)
            {
                result.insert((*client).to_owned(), source.to_owned());
            }
        }
        result
    }

    /// `PhysicalIdentity`: the first unmanaged `Audio/Sink` named `name`.
    pub(crate) fn physical_identity(&self, name: &str) -> Option<DeviceIdentity> {
        self.visible_nodes()
            .find(|(_, node)| node.is_physical_sink() && node.name() == Some(name))
            .map(|(id, node)| DeviceIdentity {
                id,
                serial: node.serial().unwrap_or_default().to_owned(),
            })
    }

    /// ALSA card number of one unmanaged physical sink.
    pub(crate) fn physical_alsa_card(&self, name: &str) -> Option<u32> {
        let node = self
            .visible_nodes()
            .find(|(_, node)| node.is_physical_sink() && node.name() == Some(name))
            .map(|(_, node)| node)?;

        parse_u32(&node.props, "api.alsa.pcm.card")
            .or_else(|| {
                let device_id = parse_u32(&node.props, "device.id")?;
                self.devices
                    .get(&device_id)
                    .and_then(|device| parse_u32(device, "api.alsa.card"))
            })
            .or_else(|| parse_u32(&node.props, "alsa.card"))
    }

    /// `IdentityMatches` answered from the mirror: the id is an
    /// unmanaged `Audio/Sink` named `name`, with `serial` when one is given.
    pub(crate) fn identity_matches(&self, id: u32, name: &str, serial: &str) -> bool {
        self.nodes.get(&id).is_some_and(|node| {
            node.info_seen
                && node.is_physical_sink()
                && node.name() == Some(name)
                && (serial.is_empty() || node.serial() == Some(serial))
        })
    }

    /// The first node (registry order) named `name` whose client is the
    /// process `pid`; with no `pid`, any node of that name.
    pub(crate) fn resolve(&self, name: &str, pid: Option<u32>) -> Option<u32> {
        self.visible_nodes()
            .find(|(_, node)| {
                node.name() == Some(name)
                    && pid.is_none_or(|pid| {
                        node.client_id()
                            .and_then(|client| self.clients.get(&client))
                            .and_then(ClientEntry::pid)
                            == Some(pid)
                    })
            })
            .map(|(id, _)| id)
    }

    /// The global id of the metadata object named `name`.
    pub(crate) fn metadata_id(&self, name: &str) -> Option<u32> {
        self.metadata
            .iter()
            .find(|(_, entry)| entry.name == name)
            .map(|(id, _)| *id)
    }

    fn metadata_value(&self, name: &str, subject: u32, key: &str) -> Option<&str> {
        self.metadata
            .values()
            .find(|entry| entry.name == name)
            .and_then(|entry| entry.values.get(&(subject, key.to_owned())))
            .map(String::as_str)
    }

    /// A `{"name": …}` JSON default-device value's `name`, when it is a string.
    fn default_name(&self, key: &str) -> Option<String> {
        let raw = self.metadata_value(DEFAULT_METADATA, 0, key)?;
        let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
        parsed.get("name")?.as_str().map(str::to_owned)
    }

    /// `ReadDefaultSink`: `default.audio.sink` → `name`.
    pub(crate) fn default_sink(&self) -> Option<String> {
        self.default_name(DEFAULT_SINK_KEY)
    }

    /// `default.configured.audio.sink` → `name`.
    pub(crate) fn configured_default_sink(&self) -> Option<String> {
        self.default_name(CONFIGURED_DEFAULT_SINK_KEY)
    }

    /// `ClockQuantum` and `ClockRate`: positive integers or `None`.
    pub(crate) fn clock(&self) -> Option<(u64, u64)> {
        let read = |key| {
            self.metadata_value(SETTINGS_METADATA, 0, key)
                .and_then(|value| value.trim().parse::<u64>().ok())
                .filter(|value| *value > 0)
        };
        Some((read("clock.quantum")?, read("clock.rate")?))
    }

    /// The resolved application playback streams, in node order.
    pub(crate) fn streams(&self) -> Vec<AppStream> {
        self.visible_nodes()
            .filter(|(_, node)| {
                node.media_class() == Some(STREAM_OUTPUT)
                    && !node.name().unwrap_or_default().starts_with(MANAGED_PREFIX)
                    && node.prop(MANAGED_KEY) != Some("1")
                    && !node
                        .client_id()
                        .and_then(|client| self.clients.get(&client))
                        .is_some_and(|client| {
                            client.props.get(MANAGED_KEY).map(String::as_str) == Some("1")
                        })
            })
            .filter_map(|(id, node)| {
                let client = node
                    .client_id()
                    .and_then(|client| self.clients.get(&client))
                    .map(|client| &client.props);
                let keys = identity_keys(&node.props, client);
                // clone: the canonical key is also kept in `keys`.
                let app = keys.first()?.clone();
                let name = node
                    .prop("application.name")
                    .filter(|name| !name.is_empty())
                    // clone: the display name falls back to the key, which the row also keeps.
                    .map_or_else(|| app.clone(), str::to_owned);
                Some(AppStream {
                    node_id: id,
                    app,
                    name,
                    node_name: node.name().unwrap_or_default().to_owned(),
                    generation: node.serial().unwrap_or_default().to_owned(),
                    keys,
                })
            })
            .collect()
    }

    /// The physical sink and source names, used to detect device changes.
    pub(crate) fn device_summary(&self) -> (NameRows, NameRows) {
        let rows =
            |nodes: Vec<PhysicalNode>| nodes.into_iter().map(|node| (node.id, node.name)).collect();
        (rows(self.sinks()), rows(self.sources()))
    }

    /// The visible node names with ids, used to detect node-set changes.
    pub(crate) fn node_summary(&self) -> NameRows {
        self.visible_nodes()
            .map(|(id, node)| (id, node.name().unwrap_or_default().to_owned()))
            .collect()
    }
}

/// Identity: `application.process.binary` from the client then the
/// node; then `application.name` and `node.name` from the node, then from the
/// client. Each is trimmed and lower-cased; empty and repeated keys are dropped.
/// The normalisation is the mixer's pin normalisation, so keys and pins compare.
pub(crate) fn identity_keys(node: &Props, client: Option<&Props>) -> Vec<String> {
    let empty = Props::new();
    let client = client.unwrap_or(&empty);
    let mut found: Vec<String> = Vec::new();
    let mut push = |value: Option<&String>| {
        if let Some(value) = value {
            let cleaned = value.trim().to_lowercase();
            if !cleaned.is_empty() && !found.contains(&cleaned) {
                found.push(cleaned);
            }
        }
    };
    for source in [client, node] {
        push(source.get("application.process.binary"));
    }
    for source in [node, client] {
        for key in ["application.name", "node.name"] {
            push(source.get(key));
        }
    }
    found
}
