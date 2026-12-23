//! Action execution responsibilities.

use super::command_validation::{executable_mode_allowed, file_allowed};
use super::*;
use std::os::unix::ffi::OsStrExt as _;

pub(super) fn helper_program() -> PathBuf {
    PathBuf::from(myxstream_core::install_paths::LIBEXECDIR).join("myxstream-helper")
}

pub(super) fn encode_launch_word(word: &OsStr) -> OsString {
    OsString::from(data_encoding::HEXLOWER.encode(word.as_bytes()))
}

pub(super) fn launch_app_name(worker: &OsStr) -> String {
    let basename = Path::new(worker).file_name().unwrap_or(worker);
    sanitise_launch_app_name(basename, false)
}

pub(super) fn launch_desktop_app_name(desktop_id: &str) -> String {
    let id = desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id);
    sanitise_launch_app_name(OsStr::new(id), true)
}

fn sanitise_launch_app_name(value: &OsStr, allow_dot: bool) -> String {
    let mut name = String::new();
    let mut separated = false;
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || (allow_dot && *byte == b'.') {
            name.push(char::from(*byte));
            separated = false;
        } else if !name.is_empty() && !separated {
            name.push('_');
            separated = true;
        }
        if name.len() == 64 {
            break;
        }
    }
    if separated {
        let _removed_separator = name.pop();
    }
    if name.is_empty() {
        String::from("program")
    } else {
        name
    }
}

impl OmarchyActions {
    /// Resolves environment paths but starts nothing. Called only by `main`.
    #[must_use]
    pub fn system() -> Self {
        let data_home = crate::omarchy_snapshot::application_data_home(
            std::env::var_os("MYXSTREAM_DESKTOP_DATA_HOME").map(PathBuf::from),
            std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        );
        let mut data_roots = data_home.into_iter().collect::<Vec<_>>();
        let shared = std::env::var_os("XDG_DATA_DIRS")
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        data_roots.extend(
            std::env::split_paths(&shared)
                .filter(|path| path.is_absolute() && !path.as_os_str().is_empty()),
        );
        let processes: Arc<dyn ProcessSeam> = Arc::new(SystemProcesses);
        let home_dir = myxstream_core::roots::inventory::home_dir(
            std::env::var_os("HOME").as_deref(),
            std::env::home_dir,
        )
        .filter(|path| path.is_absolute())
        .map(Arc::from);
        let runtime_dir = myxstream_store::roots::Roots::from_env()
            .map(|roots| roots.runtime_dir().to_path_buf())
            .unwrap_or_default();
        let gui_executable = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join("myxstream-gui")))
            .unwrap_or_else(|| PathBuf::from("myxstream-gui"));
        Self {
            media_bus: Arc::new(SystemMediaBus {
                // clone: the general desktop executor and the MPRIS adapter share one bounded command seam.
                processes: Arc::clone(&processes),
            }),
            // clone: the hotkey injector queries layout through the shared desktop process seam.
            hotkeys: Arc::new(SystemHotkeyInjector::new(Arc::clone(&processes))),
            processes,
            http: Arc::new(UreqHttpGet::from_process_environment()),
            media_tracker: Arc::new(Mutex::new(MediaTracker::default())),
            media_tx: watch::channel(Arc::new(MediaSnapshot::default())).0,
            media_monitor: Mutex::new(None),
            path_probe_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            path_observation_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            data_roots: data_roots.into(),
            home_dir,
            desktop_homes: DesktopHomes::from_lookup(|name| std::env::var_os(name)),
            proc_root: Arc::from(Path::new("/proc")),
            runtime_dir: runtime_dir.into(),
            gui_executable: gui_executable.into(),
            force_surface_spawn: std::env::var_os(LAUNCH_OVERRIDE).as_deref()
                == Some(std::ffi::OsStr::new(LAUNCH_SPAWN)),
            surface_children: Mutex::new(Vec::new()),
        }
    }

    pub(super) async fn execute(&self, request: CapabilityRequest) -> Result<Value, String> {
        let arguments = request.arguments;
        match request.operation.as_str() {
            "desktop.hotkey" => self.hotkey(&arguments).await.map(|()| Value::Null),
            "desktop.text" => self.text(&arguments).await.map(|()| Value::Null),
            "desktop.openUrl" => self.open_url(&arguments).await.map(|()| Value::Null),
            "desktop.openPluginUrl" => {
                let url = text(&arguments, "url")?;
                myxstream_plugins::sdk_provider::open_url_scheme(url)
                    .ok_or("Invalid plugin URL")?;
                self.launch_user_program_in(
                    ["gio", "open", "--", url]
                        .into_iter()
                        .map(OsString::from)
                        .collect(),
                    self.home_dir.as_deref().map(Path::to_path_buf),
                    None,
                    true,
                )
                .await
                .map(|()| Value::Null)
            }
            "desktop.httpGet" => self.http_get(&arguments).await.map(Value::from),
            "desktop.openPath" => self.open_path(&arguments).await.map(|()| Value::Null),
            "desktop.application" => self.application(&arguments).await.map(|()| Value::Null),
            "desktop.close" => self.close(&arguments).await.map(Value::from),
            "desktop.media" => self.media(&arguments).await.map(|()| Value::Null),
            "desktop.command" => self.command(&arguments).await.map(|()| Value::Null),
            "desktop.integration" => self.integration(&arguments).await.map(|()| Value::Null),
            "desktop.probe" => self.probe(&arguments, false).await,
            "desktop.observePath" => self.probe(&arguments, true).await,
            "desktop.virtualDeck" => self.virtual_deck(&arguments).await.map(Value::Bool),
            _ => Err(String::from("Unsupported desktop action")),
        }
    }

    pub(super) fn surface(&self, id: &str) -> Surface {
        Surface::new(&self.runtime_dir, id)
    }

    pub(super) fn surface_holder(&self, id: &str) -> Result<InstanceHolder, String> {
        self.surface(id)
            .holder()
            .map_err(|_| String::from("The virtual deck state could not be inspected"))
    }

    pub(super) fn surface_running(&self, id: &str) -> Result<bool, String> {
        self.surface(id)
            .is_running()
            .map_err(|_| String::from("The virtual deck state could not be inspected"))
    }

    pub(super) async fn surface_shown_here(&self, id: &str) -> bool {
        let surface = self.surface(id);
        tokio::task::spawn_blocking(move || surface.show_here())
            .await
            .unwrap_or(false)
    }

    pub(super) async fn unit_observation(&self, id: &str) -> Result<(UnitLoadState, bool), String> {
        let output = self
            .processes
            .run(
                vec![
                    String::from("systemctl"),
                    String::from("--user"),
                    String::from("show"),
                    unit_name(id),
                    String::from("--property=LoadState"),
                    String::from("--property=ActiveState"),
                ],
                None,
            )
            .await?;
        let text = String::from_utf8_lossy(&output.stdout);
        let state = unit_load_state(output.code == 0, &text, "");
        let active = text.lines().any(|line| line == "ActiveState=active");
        Ok((state, active))
    }

    pub(super) fn reap_surface_children(&self) {
        if let Ok(mut children) = self.surface_children.lock() {
            children.retain_mut(|child| matches!(child.exited(), Ok(None)));
        }
    }

    pub(super) async fn spawn_virtual_deck(&self, id: &str) -> Result<(), String> {
        self.reap_surface_children();
        let mut child = self
            .processes
            .launch_surface(
                vec![
                    self.gui_executable.to_string_lossy().into_owned(),
                    String::from("--virtual-deck"),
                    id.to_owned(),
                ],
                self.force_surface_spawn,
            )
            .await?;
        let deadline = tokio::time::Instant::now() + SURFACE_START_TIMEOUT;
        let outcome = loop {
            if matches!(self.surface_holder(id)?, InstanceHolder::Held(_)) {
                break Ok(());
            }
            if let Some(code) = child.exited()? {
                break Err(if code == 0 {
                    String::from("The virtual deck exited before it started")
                } else {
                    format!("The virtual deck exited during start-up ({code})")
                });
            }
            if tokio::time::Instant::now() >= deadline {
                break Err(String::from(
                    "The virtual deck did not start within 2 seconds",
                ));
            }
            tokio::time::sleep(SURFACE_START_POLL).await;
        };
        if let Ok(mut children) = self.surface_children.lock() {
            children.push(child);
        }
        outcome
    }

    pub(super) async fn ensure_virtual_deck(&self, id: &str) -> Result<(), String> {
        if self.surface_running(id)? {
            return Ok(());
        }
        if self.force_surface_spawn {
            return self.spawn_virtual_deck(id).await;
        }
        let (state, active) = self.unit_observation(id).await?;
        match state {
            UnitLoadState::NotFound => return self.spawn_virtual_deck(id).await,
            UnitLoadState::Blocked(_) | UnitLoadState::Unavailable(_) => {
                return Err(String::from("The virtual deck service is unavailable"));
            }
            UnitLoadState::Loaded if active => return Ok(()),
            UnitLoadState::Loaded => {}
        }
        let started = self
            .processes
            .run(
                vec![
                    String::from("systemctl"),
                    String::from("--user"),
                    String::from("start"),
                    unit_name(id),
                ],
                None,
            )
            .await?;
        if started.code != 0 {
            return Err(String::from("systemd could not start the virtual deck"));
        }
        let (state, active) = self.unit_observation(id).await?;
        if state == UnitLoadState::Loaded && active {
            Ok(())
        } else {
            Err(String::from(
                "The virtual deck service did not become active",
            ))
        }
    }

    pub(super) async fn virtual_deck(&self, fields: &Map<String, Value>) -> Result<bool, String> {
        let id = text(fields, "device")?;
        let visible = fields
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match fields.get("set").and_then(Value::as_str) {
            Some("hidden") => return Ok(false),
            Some("shown") => {
                if visible && self.surface_running(id)? {
                    // show-here only moves an on-screen deck to the user's
                    // workspace; whatever the surface answers, it stays shown.
                    self.surface_shown_here(id).await;
                    return Ok(true);
                }
                self.ensure_virtual_deck(id).await?;
                return Ok(true);
            }
            Some(_) => return Err(String::from("Invalid virtual deck state")),
            None => {}
        }
        if visible && self.surface_running(id)? && !self.surface_shown_here(id).await {
            return Ok(false);
        }
        self.ensure_virtual_deck(id).await?;
        Ok(true)
    }

    pub(super) async fn hotkey(&self, fields: &Map<String, Value>) -> Result<(), String> {
        let hotkey = fields
            .get("hotkey")
            .and_then(Value::as_object)
            .ok_or("Configure action")?;
        let repeat = fields
            .get("repeat")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .min(8);
        let stroke = hotkey_stroke(hotkey)?;
        self.inject_hotkey(stroke, repeat).await
    }

    pub(super) async fn text(&self, args: &Map<String, Value>) -> Result<(), String> {
        let authored = text(args, "text")?;
        match text(args, "mode")? {
            "type" => {
                let output = self
                    .processes
                    .run(
                        vec![String::from("wtype"), String::from("-")],
                        Some(authored.as_bytes().to_vec()),
                    )
                    .await?;
                if output.code != 0 {
                    return Err(String::from("Text entry was refused"));
                }
            }
            "paste" => {
                let output = self
                    .processes
                    .run(
                        vec![String::from("wl-copy")],
                        Some(authored.as_bytes().to_vec()),
                    )
                    .await?;
                if output.code != 0 {
                    return Err(String::from("The clipboard could not be set"));
                }
                let (mods, key) = self
                    .paste_binding()
                    .await
                    .unwrap_or_else(|| (vec!["CTRL"], String::from("V")));
                self.inject_hotkey(stroke(&mods, &key)?, 1).await?;
            }
            _ => return Err(String::from("Configure action")),
        }
        if args.get("pressEnter").and_then(Value::as_bool) == Some(true) {
            self.inject_hotkey(stroke(&[], "RETURN")?, 1).await?;
        }
        Ok(())
    }

    async fn inject_hotkey(
        &self,
        stroke: crate::omarchy_actions::virtual_keyboard::HotkeyStroke,
        repeat: u64,
    ) -> Result<(), String> {
        self.hotkeys.send(&stroke, repeat).await
    }

    /// The modifiers and key of Hyprland's "Universal paste" binding.
    pub(super) async fn paste_binding(&self) -> Option<(Vec<&'static str>, String)> {
        let output = self.run(&["hyprctl", "-j", "binds"]).await.ok()?;
        let rows = serde_json::from_slice::<Value>(&output.stdout).ok()?;
        for row in rows.as_array()? {
            let row = row.as_object()?;
            if row.get("description").and_then(Value::as_str) != Some("Universal paste") {
                continue;
            }
            let mask = row.get("modmask").and_then(Value::as_u64)?;
            let key = row.get("key").and_then(Value::as_str)?.to_ascii_uppercase();
            let mods = [(1, "SHIFT"), (4, "CTRL"), (8, "ALT"), (64, "SUPER")]
                .into_iter()
                .filter(|(bit, _)| mask & bit != 0)
                .map(|(_, name)| name)
                .collect();
            return Some((mods, key));
        }
        None
    }

    pub(super) async fn open_url(&self, fields: &Map<String, Value>) -> Result<(), String> {
        let url = checked_url(text(fields, "url")?)?;
        let browser = text(fields, "browser")?;
        if browser.is_empty() {
            self.launch_user_program(vec!["gio", "open", url]).await
        } else {
            self.launch_desktop_application(browser, Some(url)).await
        }
    }

    pub(super) async fn http_get(&self, fields: &Map<String, Value>) -> Result<u16, String> {
        let url = checked_url(text(fields, "url")?)?;
        let method = match fields
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("get")
        {
            "get" => HttpMethod::Get,
            "post" => HttpMethod::Post,
            _ => return Err(String::from("The web request failed")),
        };
        let content_type = fields
            .get("contentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if method == HttpMethod::Post
            && !matches!(
                content_type,
                "application/json"
                    | "application/x-www-form-urlencoded"
                    | "text/plain; charset=utf-8"
            )
        {
            return Err(String::from("The web request failed"));
        }
        let body = fields.get("body").and_then(Value::as_str).unwrap_or("");
        self.http
            .status(url, method, content_type, body)
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn open_path(&self, args: &Map<String, Value>) -> Result<(), String> {
        let path = expand_home_path(text(args, "path")?, self.home_dir.as_deref())
            .ok_or("The local file is unavailable or executable")?;
        if !safe_file(&path) {
            return Err(String::from("The local file is unavailable or executable"));
        }
        self.launch_user_program(vec![
            String::from("gio"),
            String::from("open"),
            path.to_string_lossy().into_owned(),
        ])
        .await?;
        Ok(())
    }

    pub(super) async fn application(&self, args: &Map<String, Value>) -> Result<(), String> {
        let desktop_id = text(args, "desktopId")?;
        let identities = self
            .identities(desktop_id)
            .await
            .ok_or("Application is no longer installed")?;
        let front = args.get("bringToFront").and_then(Value::as_bool) == Some(true);
        if front && self.focus_candidates(&identities).await? {
            return Ok(());
        }
        self.launch_desktop_application(desktop_id, None).await
    }

    pub(super) async fn close(&self, args: &Map<String, Value>) -> Result<u64, String> {
        let desktop_id = args.get("desktopId").and_then(Value::as_str).unwrap_or("");
        let path = args.get("path").and_then(Value::as_str).unwrap_or("");
        let force = args.get("force").and_then(Value::as_bool) == Some(true);
        if !desktop_id.is_empty() {
            let identities = self
                .identities(desktop_id)
                .await
                .ok_or("Application is no longer installed")?;
            let clients = self.app_clients(&identities, true).await?;
            let mut closed = 0_u64;
            for address in clients {
                if !valid_address(&address) {
                    continue;
                }
                // Hyprland 0.56.2's Lua API declares both
                // `hl.dsp.window.close` and `.kill` with the same
                // `{ window = "address:…" }` selector. Force-quit stays a
                // compositor dispatch; direct signals are confined to
                // close-by-path (`signal`).
                let operation = if force { "window.kill" } else { "window.close" };
                let dispatch = format!("hl.dsp.{operation}({{ window = \"address:{address}\" }})");
                if self.run(&["hyprctl", "dispatch", &dispatch]).await?.code == 0 {
                    closed = closed.saturating_add(1);
                }
            }
            return Ok(closed);
        }
        Ok(u64::try_from(self.close_executable(path, force).await).unwrap_or(u64::MAX))
    }

    pub(super) async fn media(&self, args: &Map<String, Value>) -> Result<(), String> {
        let wanted = text(args, "player")?;
        let exact = format!("{MPRIS_PREFIX}{wanted}");
        let instance = format!("{exact}.");
        let matches =
            |name: &str| wanted.is_empty() || name == exact || name.starts_with(&instance);
        let mut players = self
            .media_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .names()
            .into_iter()
            .filter(|name| matches(name))
            .collect::<Vec<_>>();
        players.sort();
        if players.is_empty() {
            // One list-only recovery closes observer start/restart races. Do
            // not issue press-time status queries: deterministic bus-name
            // order is the bounded fallback when the tracker has no match.
            players = self
                .media_bus
                .players()
                .await?
                .into_iter()
                .filter(|name| matches(name))
                .collect();
            players.sort();
            players.dedup();
        }
        let player = if wanted.is_empty() {
            self.media_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .choose(&players)
                .or_else(|| players.first().cloned())
                .ok_or("No matching media player is running")?
        } else {
            players
                .first()
                .cloned() // clone: the selected pinned bus name outlives the candidate vector.
                .ok_or("No matching media player is running")?
        };
        let method = match text(args, "operation")? {
            "play-pause" => "PlayPause",
            "play" => "Play",
            "pause" => "Pause",
            "next" => "Next",
            "previous" => "Previous",
            "stop" => "Stop",
            _ => return Err(String::from("Configure action")),
        };
        self.media_bus.transport(&player, method).await
    }

    pub(super) async fn command(&self, fields: &Map<String, Value>) -> Result<(), String> {
        let executable = expand_home_path(text(fields, "executable")?, self.home_dir.as_deref())
            .ok_or("The command is unavailable or unsafe")?;
        if !safe_executable(&executable) {
            return Err(String::from("The command is unavailable or unsafe"));
        }
        let start_in = fields.get("startIn").and_then(Value::as_str).unwrap_or("");
        let start_in = if start_in.is_empty() {
            self.home_dir.as_deref().map(Path::to_path_buf)
        } else {
            Some(
                expand_home_path(start_in, self.home_dir.as_deref())
                    .ok_or("The command is unavailable or unsafe")?,
            )
        };
        if start_in
            .as_deref()
            .is_some_and(|path| !safe_directory(path))
        {
            return Err(String::from("The command is unavailable or unsafe"));
        }
        let mut command = vec![
            executable
                .canonicalize()
                .map_err(|_| String::from("The command is unavailable or unsafe"))?
                .into_os_string(),
        ];
        command.extend(
            fields
                .get("arguments")
                .and_then(Value::as_array)
                .ok_or("Configure action")?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()
                .ok_or("Configure action")?
                .into_iter()
                .map(OsString::from),
        );
        self.launch_user_program_in(command, start_in, None, false)
            .await?;
        Ok(())
    }

    pub(super) async fn integration(&self, fields: &Map<String, Value>) -> Result<(), String> {
        let operation = text(fields, "operation")?;
        let (route, command) = match operation {
            "menu" => ("omarchy menu", &["omarchy", "menu", "summon"][..]),
            "terminal" => (
                "omarchy launch terminal",
                &["omarchy", "launch", "terminal"][..],
            ),
            "browser" => (
                "omarchy launch browser",
                &["omarchy", "launch", "browser"][..],
            ),
            "lock" => ("omarchy system lock", &["omarchy", "system", "lock"][..]),
            "nightlight" => (
                "omarchy toggle nightlight",
                &["omarchy", "toggle", "nightlight"][..],
            ),
            "stay-awake" => ("omarchy toggle idle", &["omarchy", "toggle", "idle"][..]),
            "agents" => (
                "omarchy shell",
                &["omarchy", "shell", "omarchy.agents", "toggle"][..],
            ),
            _ => return Err(String::from("Configure action")),
        };
        if !self.processes.tool_available("omarchy") || !self.processes.session_available() {
            return Err(String::from("Omarchy is unavailable in this session"));
        }
        let capabilities = self.run(&["omarchy", "commands", "--json"]).await?;
        let supported = serde_json::from_slice::<Value>(&capabilities.stdout).is_ok_and(|value| {
            value
                .get("commands")
                .and_then(Value::as_array)
                .is_some_and(|rows| {
                    rows.iter()
                        .any(|row| row.get("route").and_then(Value::as_str) == Some(route))
                })
        });
        if capabilities.code != 0 || !supported {
            return Err(String::from("This Omarchy action is not supported"));
        }
        if matches!(operation, "terminal" | "browser") {
            let code = self
                .processes
                .launch_unwrapped(
                    command
                        .iter()
                        .map(|argument| (*argument).to_owned())
                        .collect(),
                    self.home_dir.as_deref().map(Path::to_path_buf),
                    &self.desktop_homes,
                )
                .await?;
            if code != 0 {
                return Err(String::from("Omarchy refused that action"));
            }
        } else if self.run(command).await?.code != 0 {
            return Err(String::from("Omarchy refused that action"));
        }
        Ok(())
    }

    pub(super) async fn probe(
        &self,
        args: &Map<String, Value>,
        observation: bool,
    ) -> Result<Value, String> {
        let raw_path = text(args, "path")?.to_owned();
        let kind = text(args, "kind")?.to_owned();
        let start_in = args
            .get("startIn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let home_dir = self.home_dir.clone(); // clone: the bounded blocking probe owns the raw home path.
        let processes = Arc::clone(&self.processes); // clone: the file probe checks gio on the blocking worker.
        // clone: the blocking worker owns the permit from its own lane.
        let gate = Arc::clone(if observation {
            &self.path_observation_gate
        } else {
            &self.path_probe_gate
        });
        tokio::time::timeout(PATH_PROBE_TIMEOUT, async move {
            let permit = gate
                .acquire_owned()
                .await
                .map_err(|_| String::from("Desktop path probe unavailable"))?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                Ok(match kind.as_str() {
                    "file" => file_probe(&raw_path, home_dir.as_deref(), processes.as_ref(), observation),
                    "command" => serde_json::json!({
                        "executable": executable_status(&raw_path, home_dir.as_deref(), processes.as_ref(), observation),
                        "startIn": directory_status(&start_in, home_dir.as_deref(), processes.as_ref(), observation),
                    }),
                    _ => Value::Bool(false),
                })
            })
            .await
            .map_err(|_| String::from("Desktop path probe unavailable"))?
        })
        .await
        .map_err(|_| String::from("Desktop path probe timed out"))?
    }
}

fn file_probe(
    raw: &str,
    home: Option<&Path>,
    processes: &dyn ProcessSeam,
    observation: bool,
) -> Value {
    match expand_home_path(raw, home) {
        Some(path) => match processes.path_metadata(&path) {
            Ok(metadata) if !file_allowed(&path, &metadata) => Value::Bool(false),
            Ok(_) if processes.tool_available("gio") => Value::Bool(true),
            Err(error) if !observation || absent_path(error.kind()) => Value::Bool(false),
            _ => Value::Null,
        },
        None if expand_home_path(raw, Some(Path::new("/"))).is_some() => Value::Null,
        None => Value::Bool(false),
    }
}

fn absent_path(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn metadata_status(error: &std::io::Error, observation: bool) -> &'static str {
    if !observation || absent_path(error.kind()) {
        "missing"
    } else {
        "unknown"
    }
}

fn executable_status(
    value: &str,
    home_dir: Option<&Path>,
    processes: &dyn ProcessSeam,
    observation: bool,
) -> &'static str {
    if value.is_empty() {
        return "empty";
    }
    let Some(path) = expand_home_path(value, home_dir) else {
        return "invalid";
    };
    let metadata = match processes.path_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) => return metadata_status(&error, observation),
    };
    if metadata.is_dir() {
        return "directory";
    }
    if !executable_mode_allowed(&path, &metadata) || metadata.permissions().mode() & 0o111 == 0 {
        return "notExecutable";
    }
    match rustix::fs::access(&path, rustix::fs::Access::EXEC_OK) {
        Ok(()) => "ready",
        Err(_) if !observation => "notExecutable",
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => "missing",
        Err(_) => "unknownExecutable",
    }
}

fn directory_status(
    value: &str,
    home_dir: Option<&Path>,
    processes: &dyn ProcessSeam,
    observation: bool,
) -> &'static str {
    if value.is_empty() && home_dir.is_none() {
        return "ready";
    }
    let expanded = if value.is_empty() {
        home_dir.map(Path::to_path_buf)
    } else {
        expand_home_path(value, home_dir)
    };
    let Some(path) = expanded else {
        return "invalid";
    };
    match processes.path_metadata(&path) {
        Ok(metadata) if metadata.is_dir() => "ready",
        Ok(_) => "notDirectory",
        Err(error) => metadata_status(&error, observation),
    }
}

impl OmarchyActions {
    /// Starts a user-facing program outside deckd's service group. The
    /// worker is probed first; later wrapper or helper failures report the
    /// existing desktop-session sentence rather than misnaming that worker.
    pub(super) async fn launch_user_program<T>(&self, command: Vec<T>) -> Result<(), String>
    where
        T: Into<OsString>,
    {
        let working_dir = self.home_dir.as_deref().map(Path::to_path_buf);
        let command = command.into_iter().map(Into::into).collect();
        self.launch_user_program_in(command, working_dir, None, false)
            .await
    }

    async fn launch_desktop_application(
        &self,
        desktop_id: &str,
        url: Option<&str>,
    ) -> Result<(), String> {
        let working_dir = self.home_dir.as_deref().map(Path::to_path_buf);
        // GTK receives the identifier as one operand, including a leading hyphen.
        let command = ["gtk-launch", "--", desktop_id]
            .into_iter()
            .chain(url)
            .map(OsString::from)
            .collect();
        self.launch_user_program_in(
            command,
            working_dir,
            Some(launch_desktop_app_name(desktop_id)),
            false,
        )
        .await
    }

    async fn launch_user_program_in(
        &self,
        mut command: Vec<OsString>,
        working_dir: Option<PathBuf>,
        app_name: Option<String>,
        plugin_opener: bool,
    ) -> Result<(), String> {
        if working_dir.is_none() {
            tracing::warn!(
                "desktop home folder is unavailable; preserving deckd's working directory"
            );
        }
        // clone: rationale: retain the original worker name while replacing argv[0] with its path.
        let worker = command.first().ok_or("Desktop command is empty")?.clone();
        let worker_name = worker.to_string_lossy();
        let resolved = self
            .processes
            .resolve_program(&worker)
            .ok_or_else(|| format!("Required desktop tool is unavailable: {worker_name}"))?;
        if let Some(program) = command.first_mut() {
            *program = resolved.into_os_string();
        }
        let app_name = app_name.unwrap_or_else(|| launch_app_name(&worker));
        let mut shim = vec![
            helper_program().into_os_string(),
            OsString::from("launch-shim"),
        ];
        match working_dir {
            Some(directory) => {
                shim.push(OsString::from("--working-directory"));
                shim.push(encode_launch_word(directory.as_os_str()));
            }
            None => shim.push(OsString::from("--same-dir")),
        }
        shim.push(OsString::from("--"));
        shim.extend(command.iter().map(|word| encode_launch_word(word)));
        let wrapped = if self.processes.tool_available("uwsm-app") {
            let mut argv = vec![
                OsString::from("uwsm-app"),
                OsString::from("-t"),
                OsString::from("scope"),
                OsString::from("-a"),
                OsString::from(app_name),
                OsString::from("--"),
            ];
            argv.extend(shim);
            argv
        } else if self.processes.tool_available("systemd-run") {
            let mut argv = vec![
                OsString::from("systemd-run"),
                OsString::from("--user"),
                OsString::from("--scope"),
                OsString::from("--slice=app.slice"),
                OsString::from("--collect"),
                OsString::from("--same-dir"),
                OsString::from("--expand-environment=no"),
                OsString::from("--"),
            ];
            argv.extend(shim);
            argv
        } else {
            return Err(String::from("Desktop session unavailable"));
        };
        let result = if plugin_opener {
            self.processes
                .launch_plugin_opener(wrapped, &self.desktop_homes)
                .await
        } else {
            self.processes.launch(wrapped, &self.desktop_homes).await
        };
        result.map_err(|_| String::from("Desktop session unavailable"))
    }

    pub(super) async fn focus_candidates(
        &self,
        identities: &ApplicationIdentity,
    ) -> Result<bool, String> {
        for address in self.app_clients(identities, true).await? {
            if !valid_address(&address) {
                continue;
            }
            let dispatch = format!("hl.dsp.focus({{ window = \"address:{address}\" }})");
            if self.run(&["hyprctl", "dispatch", &dispatch]).await?.code != 0 {
                return Err(String::from("Desktop session unavailable"));
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// The `address` of every matching client in compositor order. Ordinary
    /// entries retain the class rule. A terminal entry instead needs its
    /// unambiguous resolved program as a direct child of a pid owned by
    /// exactly one compositor client.
    pub(super) async fn app_clients(
        &self,
        identities: &ApplicationIdentity,
        unavailable_is_error: bool,
    ) -> Result<Vec<String>, String> {
        let output = self
            .run(&["hyprctl", "-j", "clients"])
            .await
            .map_err(|error| {
                if unavailable_is_error {
                    String::from("Desktop session unavailable")
                } else {
                    error
                }
            })?;
        if output.code != 0 {
            if unavailable_is_error {
                return Err(String::from("Desktop session unavailable"));
            }
            return Ok(Vec::new());
        }
        let value = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
        let clients = value.as_array().map_or(&[][..], Vec::as_slice);
        if !identities.terminal {
            return Ok(clients
                .iter()
                .filter_map(Value::as_object)
                .filter(|client| {
                    ["class", "initialClass"].iter().any(|key| {
                        client
                            .get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(|value| identities.windows.contains(&value.to_lowercase()))
                    })
                })
                .filter_map(|client| client.get("address").and_then(Value::as_str))
                .map(str::to_owned)
                .collect());
        }
        let Some(program) = identities.terminal_program.as_ref() else {
            return Ok(Vec::new());
        };
        let candidates = clients
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|client| {
                Some((
                    client.get("address")?.as_str()?.to_owned(),
                    u32::try_from(client.get("pid")?.as_u64()?).ok()?,
                ))
            })
            .collect::<Vec<_>>();
        let program = program.clone(); // clone: the blocking matcher owns the resolved program identity.
        let proc_root = Arc::clone(&self.proc_root); // clone: the blocking process-tree reads own the proc root.
        let processes = Arc::clone(&self.processes); // clone: the blocking matcher owns the process seam.
        let (matches, refused_running_program) = tokio::task::spawn_blocking(move || {
            let snapshot = processes.process_snapshot(&proc_root);
            if snapshot.overflowed {
                return (Vec::new(), false);
            }
            let pid_counts = candidates.iter().fold(
                std::collections::BTreeMap::<u32, usize>::new(),
                |mut counts, (_, pid)| {
                    counts
                        .entry(*pid)
                        .and_modify(|count| *count = count.saturating_add(1))
                        .or_insert(1);
                    counts
                },
            );
            let program_running = snapshot
                .processes
                .iter()
                .any(|process| terminal_process_matches(processes.as_ref(), process, &program));
            let matches = candidates
                .into_iter()
                .filter(|(_, pid)| pid_counts.get(pid) == Some(&1))
                .filter(|(_, pid)| {
                    program.direct_match_allowed
                        && snapshot.processes.iter().any(|process| {
                            process.parent == *pid
                                && terminal_process_matches(processes.as_ref(), process, &program)
                        })
                })
                .map(|(address, _)| address)
                .collect::<Vec<_>>();
            let refused = matches.is_empty() && program_running;
            (matches, refused)
        })
        .await
        .map_err(|_| String::from("Desktop session unavailable"))?;
        if refused_running_program {
            Err(String::from("Cannot find its window"))
        } else {
            Ok(matches)
        }
    }

    /// The window identities of a visible desktop entry, read on a
    /// blocking worker: the walk reads every data
    /// root, and a hung root (a stale mount) must not stall a runtime
    /// thread. A worker that cannot finish (runtime shutdown) is "no
    /// entry".
    pub(super) async fn identities(&self, desktop_id: &str) -> Option<ApplicationIdentity> {
        let roots = Arc::clone(&self.data_roots); // clone: the blocking walk owns the data roots.
        let processes = Arc::clone(&self.processes); // clone: TryExec checks run on the blocking worker.
        let desktop_id = desktop_id.to_owned();
        tokio::task::spawn_blocking(move || identities(&roots, processes.as_ref(), &desktop_id))
            .await
            .ok()
            .flatten()
    }

    /// Signals the same-uid processes running `path`; the `/proc` scan and
    /// the pidfd checks run on a blocking worker. A
    /// worker that cannot finish (runtime shutdown) closed nothing.
    pub(super) async fn close_executable(&self, path: &str, force: bool) -> usize {
        let proc_root = Arc::clone(&self.proc_root); // clone: the blocking scan owns the proc root.
        let processes = Arc::clone(&self.processes); // clone: the blocking scan signals through the seam.
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            close_executable(&proc_root, processes.as_ref(), &path, force)
        })
        .await
        .unwrap_or(0)
    }

    pub(super) async fn run(&self, argv: &[&str]) -> Result<ProcessOutput, String> {
        self.processes
            .run_with_homes(owned_argv(argv), None, &self.desktop_homes)
            .await
    }
}

fn terminal_process_matches(
    processes: &dyn ProcessSeam,
    process: &ProcessIdentity,
    program: &TerminalProgram,
) -> bool {
    let executable = without_deleted(&process.executable);
    let executable = processes.canonical_program(&executable);
    if let Some(interpreter) = &program.interpreter {
        if lexical_normalise(&executable) != lexical_normalise(interpreter) {
            return false;
        }
        let Some(argument) = process.cmdline.get(1).map(Path::new) else {
            return false;
        };
        if !argument.is_absolute() {
            return false;
        }
        let argument_canonical = processes.canonical_program(argument);
        lexical_normalise(argument) == lexical_normalise(&program.launch_path)
            || lexical_normalise(argument) == lexical_normalise(&program.canonical_path)
            || lexical_normalise(&argument_canonical) == lexical_normalise(&program.canonical_path)
    } else {
        lexical_normalise(&executable) == lexical_normalise(&program.canonical_path)
    }
}

#[cfg(test)]
mod impl_tests;
