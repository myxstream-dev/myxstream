//! Media runtime responsibilities.

use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
    #[default]
    Unknown,
}

impl PlaybackStatus {
    pub(super) fn parse(output: &[u8]) -> Self {
        match String::from_utf8_lossy(output).trim() {
            "s \"Playing\"" => Self::Playing,
            "s \"Paused\"" => Self::Paused,
            "s \"Stopped\"" => Self::Stopped,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PlayerActivity {
    pub(super) status: PlaybackStatus,
    pub(super) active_sequence: u64,
    pub(super) playing_sequence: u64,
}

#[derive(Debug, Default)]
pub(super) struct MediaTracker {
    pub(super) sequence: u64,
    pub(super) players: BTreeMap<String, PlayerActivity>,
    pub(super) metadata: BTreeMap<String, MediaMetadata>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct MediaMetadata {
    pub(super) title: String,
    pub(super) artist: String,
    pub(super) identity: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MediaRefresh {
    Initialise,
    Reconcile,
    Appearance,
}

impl MediaTracker {
    pub(super) fn initialise(&mut self, observations: Vec<(String, PlaybackStatus)>) {
        self.players.clear();
        self.metadata.clear();
        // Players already Playing in the first snapshot
        // share one sequence. Bus-name order is therefore the deterministic
        // tie.
        if observations
            .iter()
            .any(|(_, status)| *status == PlaybackStatus::Playing)
        {
            self.sequence = self.sequence.saturating_add(1);
        }
        let playing_sequence = self.sequence;
        for (name, observed) in observations {
            self.players.insert(
                name,
                PlayerActivity {
                    status: observed,
                    // Discovery of an idle player is not activity.
                    active_sequence: if observed == PlaybackStatus::Playing {
                        playing_sequence
                    } else {
                        0
                    },
                    playing_sequence: if observed == PlaybackStatus::Playing {
                        playing_sequence
                    } else {
                        0
                    },
                },
            );
        }
    }

    pub(super) fn appeared(&mut self, name: String, status: PlaybackStatus) {
        if self.players.contains_key(&name) {
            return;
        }
        let sequence = if status == PlaybackStatus::Playing {
            self.sequence = self.sequence.saturating_add(1);
            self.sequence
        } else {
            0
        };
        self.players.insert(
            name,
            PlayerActivity {
                status,
                active_sequence: sequence,
                playing_sequence: sequence,
            },
        );
    }

    pub(super) fn reconcile_snapshot(&mut self, observations: Vec<(String, PlaybackStatus)>) {
        let observed = observations.into_iter().collect::<BTreeMap<_, _>>();
        self.players.retain(|name, _| observed.contains_key(name));
        self.metadata.retain(|name, _| observed.contains_key(name));
        for (name, status) in observed {
            if self.players.contains_key(&name) {
                self.observe(name, status);
            } else {
                self.appeared(name, status);
            }
        }
    }

    pub(super) fn observe(&mut self, name: String, status: PlaybackStatus) {
        let Some(player) = self.players.get_mut(&name) else {
            // A PropertiesChanged event can beat the appearance query. It is
            // an ordered monitor event, so unlike discovery it is activity.
            self.sequence = self.sequence.saturating_add(1);
            let sequence = self.sequence;
            self.players.insert(
                name,
                PlayerActivity {
                    status,
                    active_sequence: sequence,
                    playing_sequence: if status == PlaybackStatus::Playing {
                        sequence
                    } else {
                        0
                    },
                },
            );
            return;
        };
        if player.status == status {
            return;
        }
        self.sequence = self.sequence.saturating_add(1);
        player.status = status;
        player.active_sequence = self.sequence;
        if status == PlaybackStatus::Playing {
            player.playing_sequence = self.sequence;
        }
    }

    pub(super) fn remove(&mut self, name: &str) {
        self.players.remove(name);
        self.metadata.remove(name);
    }

    pub(super) fn observe_metadata(&mut self, name: String, metadata: MediaMetadata) {
        if self.players.contains_key(&name) {
            self.metadata.insert(name, metadata);
        }
    }

    pub(super) fn snapshot(&self) -> MediaSnapshot {
        let candidates = self.names();
        let active = self.choose(&candidates).and_then(|name| {
            let activity = self.players.get(&name)?;
            let metadata = self.metadata.get(&name).cloned().unwrap_or_default();
            Some(MediaPlayerSnapshot {
                player: if metadata.identity.is_empty() {
                    fallback_player_name(&name)
                } else {
                    metadata.identity
                },
                title: metadata.title,
                artist: metadata.artist,
                playing: activity.status == PlaybackStatus::Playing,
            })
        });
        MediaSnapshot { active }
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.players.keys().cloned().collect()
    }

    pub(super) fn choose(&self, candidates: &[String]) -> Option<String> {
        let playing = candidates
            .iter()
            .filter_map(|name| {
                self.players
                    .get(name)
                    .filter(|player| player.status == PlaybackStatus::Playing)
                    .map(|player| (name, player.playing_sequence))
            })
            .collect::<Vec<_>>();
        let pool = if playing.is_empty() {
            candidates
                .iter()
                .filter_map(|name| {
                    self.players
                        .get(name)
                        .map(|player| (name, player.active_sequence))
                })
                .collect::<Vec<_>>()
        } else {
            playing
        };
        // Candidates arrive sorted. Strict replacement preserves the first
        // name on the only possible tie (initial discovery saturation).
        pool.into_iter()
            .fold(None, |selected, candidate| match selected {
                Some((_, sequence)) if sequence >= candidate.1 => selected,
                _ => Some(candidate),
            })
            .map(|(name, _)| name.to_owned())
    }
}

#[async_trait]
pub(super) trait MediaBus: Send + Sync + fmt::Debug {
    async fn players(&self) -> Result<Vec<String>, String>;
    async fn playback_status(&self, player: &str) -> Result<PlaybackStatus, String>;
    async fn metadata(&self, player: &str) -> Result<MediaMetadata, String>;
    async fn transport(&self, player: &str, method: &str) -> Result<(), String>;
    async fn monitor(
        &self,
        changed: mpsc::Sender<MediaEvent>,
        stop: watch::Receiver<bool>,
    ) -> Result<(), String>;
}

#[derive(Debug)]
pub(super) enum MediaEvent {
    Initial(Vec<String>),
    Appeared(String),
    Disappeared(String),
    Status(String, PlaybackStatus),
    Metadata(String),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum NameOwnerChange {
    Appeared(String),
    Disappeared(String),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum NameOwnerEvent {
    Subscribed,
    Changed(NameOwnerChange),
}

#[derive(Debug)]
pub(super) struct SystemMediaBus {
    pub(super) processes: Arc<dyn ProcessSeam>,
}

#[async_trait]
impl MediaBus for SystemMediaBus {
    async fn players(&self) -> Result<Vec<String>, String> {
        let output = self
            .processes
            .run(
                owned_argv(&["busctl", "--user", "--no-pager", "--no-legend", "list"]),
                None,
            )
            .await?;
        if output.code != 0 {
            return Err(String::from("The media service could not be queried"));
        }
        Ok(player_names(&output.stdout))
    }

    async fn playback_status(&self, player: &str) -> Result<PlaybackStatus, String> {
        let output = self
            .processes
            .run(
                owned_argv(&[
                    "busctl",
                    "--user",
                    "get-property",
                    player,
                    "/org/mpris/MediaPlayer2",
                    "org.mpris.MediaPlayer2.Player",
                    "PlaybackStatus",
                ]),
                None,
            )
            .await?;
        if output.code != 0 {
            return Err(String::from("The media service could not be queried"));
        }
        Ok(PlaybackStatus::parse(&output.stdout))
    }

    async fn metadata(&self, player: &str) -> Result<MediaMetadata, String> {
        let output = self
            .processes
            .run(
                owned_argv(&[
                    "busctl",
                    "--user",
                    "--json=short",
                    "get-property",
                    player,
                    "/org/mpris/MediaPlayer2",
                    "org.mpris.MediaPlayer2.Player",
                    "Metadata",
                ]),
                None,
            )
            .await?;
        if output.code != 0 {
            return Err(String::from("The media service could not be queried"));
        }
        let mut metadata = parse_media_metadata(&output.stdout);
        let identity = self
            .processes
            .run(
                owned_argv(&[
                    "busctl",
                    "--user",
                    "--json=short",
                    "get-property",
                    player,
                    "/org/mpris/MediaPlayer2",
                    "org.mpris.MediaPlayer2",
                    "Identity",
                ]),
                None,
            )
            .await;
        if let Ok(identity) = identity
            && identity.code == 0
        {
            metadata.identity = parse_busctl_string(&identity.stdout).unwrap_or_default();
        }
        Ok(metadata)
    }

    async fn transport(&self, player: &str, method: &str) -> Result<(), String> {
        let operation = format!("org.mpris.MediaPlayer2.Player.{method}");
        let output = self
            .processes
            .run(
                owned_argv(&[
                    "gdbus",
                    "call",
                    "--session",
                    "--dest",
                    player,
                    "--object-path",
                    "/org/mpris/MediaPlayer2",
                    "--method",
                    &operation,
                ]),
                None,
            )
            .await?;
        if output.code != 0 {
            return Err(String::from("The media player refused that command"));
        }
        Ok(())
    }

    async fn monitor(
        &self,
        changed: mpsc::Sender<MediaEvent>,
        mut stop: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let mut watchers =
            BTreeMap::<String, (watch::Sender<bool>, tokio::task::JoinHandle<()>)>::new();
        let (owner_tx, mut owner_rx) = mpsc::channel(32);
        let owner_stop = stop.clone(); // clone: discovery and player supervision share the lifecycle edge.
        let mut owner_task = tokio::spawn(async move {
            monitor_name_owners(owner_tx, owner_stop).await;
        });
        let mut initial = true;
        while !*stop.borrow() {
            tokio::select! {
                owner = owner_rx.recv() => match owner {
                    Some(NameOwnerEvent::Subscribed) => {
                        let players = bounded_media_watchers(self.players().await?);
                        let listed = players.iter().cloned().collect::<HashSet<_>>();
                        let removed = watchers
                            .keys()
                            .filter(|player| !listed.contains(*player))
                            .cloned()
                            .collect::<Vec<_>>();
                        for player in removed {
                            if let Some((player_stop, task)) = watchers.remove(&player) {
                                let _sent = player_stop.send(true);
                                let _joined = task.await;
                            }
                            if !initial && changed.send(MediaEvent::Disappeared(player)).await.is_err() {
                                break;
                            }
                        }
                        if initial
                            // clone: the initial event and watcher setup both retain the snapshot.
                            && changed.send(MediaEvent::Initial(players.clone())).await.is_err()
                        {
                            break;
                        }
                        for player in players {
                            if !watchers.contains_key(&player) {
                                // clone: the event is published before the watcher takes ownership.
                                if !initial && changed.send(MediaEvent::Appeared(player.clone())).await.is_err() {
                                    break;
                                }
                                start_player_monitor(&mut watchers, player, &changed);
                            }
                        }
                        initial = false;
                    }
                    Some(NameOwnerEvent::Changed(NameOwnerChange::Appeared(player))) => {
                        if !watchers.contains_key(&player)
                            && watchers.len() < MAX_MEDIA_PLAYER_WATCHERS
                        {
                            // clone: discovery publishes the name before the watcher owns it.
                            if changed.send(MediaEvent::Appeared(player.clone())).await.is_err() {
                                break;
                            }
                            start_player_monitor(&mut watchers, player, &changed);
                        }
                    }
                    Some(NameOwnerEvent::Changed(NameOwnerChange::Disappeared(player))) => {
                        if let Some((player_stop, task)) = watchers.remove(&player) {
                            let _sent = player_stop.send(true);
                            let _joined = task.await;
                        }
                        if changed.send(MediaEvent::Disappeared(player)).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                result = stop.changed() => {
                    let _ = result;
                    break;
                }
                _ = &mut owner_task => break,
            }
        }
        if !owner_task.is_finished() {
            owner_task.abort();
            let _joined = owner_task.await;
        }
        for (_, (stop, task)) in watchers {
            let _sent = stop.send(true);
            let _joined = task.await;
        }
        Ok(())
    }
}

pub(super) fn player_names(output: &[u8]) -> Vec<String> {
    let mut players = String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| name.starts_with(MPRIS_PREFIX))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    players.sort();
    players.dedup();
    players
}

pub(super) fn bounded_media_watchers(mut players: Vec<String>) -> Vec<String> {
    players.sort();
    players.dedup();
    players.truncate(MAX_MEDIA_PLAYER_WATCHERS);
    players
}

pub(super) fn start_player_monitor(
    watchers: &mut BTreeMap<String, (watch::Sender<bool>, tokio::task::JoinHandle<()>)>,
    player: String,
    changed: &mpsc::Sender<MediaEvent>,
) {
    let (player_stop, player_stop_rx) = watch::channel(false);
    let player_name = player.clone(); // clone: map identity and watcher command each own the bus name.
    let player_events = changed.clone(); // clone: each player watcher feeds the one bounded observer actor.
    let task = tokio::spawn(async move {
        monitor_player(player_name, player_events, player_stop_rx).await;
    });
    watchers.insert(player, (player_stop, task));
}

pub(super) async fn monitor_name_owners(
    changed: mpsc::Sender<NameOwnerEvent>,
    mut stop: watch::Receiver<bool>,
) {
    let mut line_buffer = Vec::new();
    while !*stop.borrow() {
        let mut command = Command::new("gdbus");
        command.args([
            "monitor",
            "--session",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
        ]);
        let Some(mut session) = MonitorSession::start(command) else {
            return;
        };
        let mut subscribed = false;
        let end = loop {
            match session.next_line(&mut stop, &mut line_buffer).await {
                Ok(line) => {
                    if !subscribed {
                        subscribed = true;
                        if changed.send(NameOwnerEvent::Subscribed).await.is_err() {
                            break MonitorEnd::Stop;
                        }
                    }
                    if let Some(event) = name_owner_changed_line(line)
                        && changed.send(NameOwnerEvent::Changed(event)).await.is_err()
                    {
                        break MonitorEnd::Stop;
                    }
                }
                Err(end) => break end,
            }
        };
        session.end().await;
        if end == MonitorEnd::Stop {
            return;
        }
        tokio::select! {
            () = tokio::time::sleep(MEDIA_MONITOR_RETRY) => {}
            result = stop.changed() => {
                let _ = result;
                return;
            }
        }
    }
}

pub(super) async fn monitor_player(
    player: String,
    changed: mpsc::Sender<MediaEvent>,
    mut stop: watch::Receiver<bool>,
) {
    let mut line_buffer = Vec::new();
    while !*stop.borrow() {
        let mut command = Command::new("gdbus");
        command.args([
            "monitor",
            "--session",
            "--dest",
            &player,
            "--object-path",
            "/org/mpris/MediaPlayer2",
        ]);
        let Some(mut session) = MonitorSession::start(command) else {
            return;
        };
        let end = loop {
            match session.next_line(&mut stop, &mut line_buffer).await {
                Ok(line) => {
                    if let Some(status) = playback_status_line(line) {
                        // clone: each observed transition owns the stable player identity.
                        let event = MediaEvent::Status(player.clone(), status);
                        if changed.send(event).await.is_err() {
                            break MonitorEnd::Stop;
                        }
                    }
                    if line.contains("'Metadata':")
                        && changed
                            // clone: the queued refresh owns the monitored player's identity.
                            .send(MediaEvent::Metadata(player.clone()))
                            .await
                            .is_err()
                    {
                        break MonitorEnd::Stop;
                    }
                }
                Err(end) => break end,
            }
        };
        session.end().await;
        if end == MonitorEnd::Stop {
            return;
        }
        tokio::select! {
            () = tokio::time::sleep(MEDIA_MONITOR_RETRY) => {}
            result = stop.changed() => {
                let _ = result;
                return;
            }
        }
    }
}

/// How a monitor session ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MonitorEnd {
    /// Its output ended or carried a refused line: start a new monitor
    /// after the retry delay.
    Restart,
    /// Stopped, or the observer is gone: end the watch.
    Stop,
}

/// One running `gdbus monitor` child and its output. A session always ends
/// through [`MonitorSession::end`], which kills the child before reaping it
/// (D-O1): a refused line can come from a monitor that is still running,
/// and reaping it without a kill could wait for ever and stall shutdown.
pub(super) struct MonitorSession {
    pub(super) child: tokio::process::Child,
    pub(super) reader: BufReader<tokio::process::ChildStdout>,
}

impl MonitorSession {
    /// Spawns `command` with its output piped; `None` if it cannot start.
    pub(super) fn start(mut command: Command) -> Option<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        // `kill_on_drop` reaps the child if its stdout were somehow missing.
        let stdout = child.stdout.take()?;
        Some(Self {
            child,
            reader: BufReader::new(stdout),
        })
    }

    /// The next output line, or how the session ended: its output ended or
    /// a line was refused (over [`MAX_OUTPUT`] or not UTF-8), or `stop`
    /// changed.
    pub(super) async fn next_line<'line>(
        &mut self,
        stop: &mut watch::Receiver<bool>,
        line: &'line mut Vec<u8>,
    ) -> Result<&'line str, MonitorEnd> {
        tokio::select! {
            read = read_bounded_line(&mut self.reader, MAX_OUTPUT, line) => match read {
                Ok(Some(text)) => Ok(text),
                Ok(None) | Err(_) => Err(MonitorEnd::Restart),
            },
            result = stop.changed() => {
                let _ = result;
                Err(MonitorEnd::Stop)
            }
        }
    }

    /// Kills the child and then reaps it. The child is still unreaped, so
    /// its pid cannot have been reused; one that already exited is simply
    /// reaped.
    pub(super) async fn end(mut self) {
        let _ = self.child.kill().await;
    }
}

pub(super) fn playback_status_line(line: &str) -> Option<PlaybackStatus> {
    const MARKER: &str = "'PlaybackStatus': <'";
    let value = line.split_once(MARKER)?.1.split_once("'>")?.0;
    Some(match value {
        "Playing" => PlaybackStatus::Playing,
        "Paused" => PlaybackStatus::Paused,
        "Stopped" => PlaybackStatus::Stopped,
        _ => PlaybackStatus::Unknown,
    })
}

pub(super) fn bounded_media_text(value: &str) -> String {
    value.chars().take(MAX_MEDIA_TEXT).collect()
}

pub(super) fn fallback_player_name(name: &str) -> String {
    let suffix = name.strip_prefix(MPRIS_PREFIX).unwrap_or(name);
    let without_instance = suffix
        .rsplit_once(".instance")
        .filter(|(_, instance)| {
            !instance.is_empty() && instance.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map_or(suffix, |(base, _)| base);
    bounded_media_text(without_instance)
}

pub(super) fn parse_media_metadata(output: &[u8]) -> MediaMetadata {
    let Some(Value::Object(data)) = parse_busctl_json(output, "a{sv}") else {
        return MediaMetadata::default();
    };
    MediaMetadata {
        title: data
            .get("xesam:title")
            .and_then(|value| busctl_variant_data(value, "s"))
            .and_then(Value::as_str)
            .map_or_else(String::new, bounded_media_text),
        artist: data
            .get("xesam:artist")
            .and_then(|value| busctl_variant_data(value, "as"))
            .and_then(Value::as_array)
            .and_then(|artists| artists.first())
            .and_then(Value::as_str)
            .map_or_else(String::new, bounded_media_text),
        identity: String::new(),
    }
}

pub(super) fn parse_busctl_json(output: &[u8], signature: &str) -> Option<Value> {
    let value = serde_json::from_slice::<Value>(output).ok()?;
    let object = value.as_object()?;
    if object.len() != 2 || object.get("type")?.as_str()? != signature {
        return None;
    }
    object.get("data").cloned()
}

pub(super) fn busctl_variant_data<'a>(value: &'a Value, signature: &str) -> Option<&'a Value> {
    let object = value.as_object()?;
    (object.len() == 2 && object.get("type")?.as_str()? == signature)
        .then(|| object.get("data"))
        .flatten()
}

pub(super) fn parse_busctl_string(output: &[u8]) -> Option<String> {
    parse_busctl_json(output, "s")?
        .as_str()
        .map(bounded_media_text)
}

pub(super) fn name_owner_changed_line(line: &str) -> Option<NameOwnerChange> {
    let values = line
        .split_once(".NameOwnerChanged (")?
        .1
        .split('\'')
        .skip(1)
        .step_by(2)
        .take(3)
        .collect::<Vec<_>>();
    let [name, old_owner, new_owner] = values.as_slice() else {
        return None;
    };
    if !name.starts_with(MPRIS_PREFIX) {
        return None;
    }
    match (old_owner.is_empty(), new_owner.is_empty()) {
        (true | false, false) => Some(NameOwnerChange::Appeared((*name).to_owned())),
        (false, true) => Some(NameOwnerChange::Disappeared((*name).to_owned())),
        (true, true) => None,
    }
}

/// One line from `reader` without its trailing newline and carriage
/// returns. Each monitor reuses one `line` buffer: it is cleared first, and
/// shrunk back to 8 KiB if a long line grew it, so a monitor never keeps
/// more than that between lines. `Ok(None)` at end of output; a line longer
/// than `maximum` is consumed and refused, as is non-UTF-8.
pub(super) async fn read_bounded_line<'line, R>(
    reader: &mut R,
    maximum: usize,
    line: &'line mut Vec<u8>,
) -> io::Result<Option<&'line str>>
where
    R: AsyncBufRead + Unpin,
{
    const KEPT_CAPACITY: usize = 8 * 1024;
    line.clear();
    line.shrink_to(KEPT_CAPACITY);
    let mut too_long = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(available.len(), |position| position + 1);
        if !too_long {
            if line.len().saturating_add(count) > maximum {
                too_long = true;
            } else if let Some(chunk) = available.get(..count) {
                line.extend_from_slice(chunk);
            }
        }
        reader.consume(count);
        if newline.is_some() {
            break;
        }
    }
    if too_long {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MPRIS monitor line exceeds output limit",
        ));
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    std::str::from_utf8(line).map(Some).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "MPRIS monitor emitted non-UTF-8",
        )
    })
}

#[derive(Debug)]
pub(super) struct MediaMonitor {
    pub(super) stop: watch::Sender<bool>,
    pub(super) task: tokio::task::JoinHandle<()>,
}

impl Drop for MediaMonitor {
    fn drop(&mut self) {
        let _sent = self.stop.send(true);
        self.task.abort();
    }
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::next_bounded_line;
