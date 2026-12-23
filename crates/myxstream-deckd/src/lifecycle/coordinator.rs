//! Ordered startup, supervision and shutdown of the deck service.

use super::{
    ActionAvailability, ActionProvider, ActionResourceStore, ActorExits, AppId, Arc,
    ArchiveService, AtomicBool, AudioPeer, BoundSocket, BrightnessCoalescer, BuiltinProvider,
    Channel, Daemon, DeckPluginRuntime, DeckService, DesktopActions, DesktopRuntime,
    DesktopSnapshotRefresh, DesktopSources, DeviceRuntime, DeviceRuntimeCapabilities,
    EXIT_ACTOR_LOST, EXIT_FAILURE, EXIT_OK, Endpoint, EngineContexts, FrameOutput, HEALTH_PERIOD,
    HidBridge, HidService, HidTransport, HostCapability, HostNotice, Library, LiveEvents,
    LiveFrameScheduler, Ordering, PluginEventSink, PluginHost, PluginRuntimeHook,
    ProductCapabilities, ProductSeams, ProductTheme, ProviderRegistry, RealPluginDomain,
    RenderScheduler, RenderSeam, RuntimeClockCapability, RuntimeJoin, RuntimeTheme, RuntimeView,
    SERVER_STOP, SdkProvider, Server, ServerConfig, SettingsBackend, SocketConnector, StartupGc,
    Store, StoreBackend, StoreSettings, TASK_STOP, Text, catalog_references,
    derive_follow_theme_if_loaded, exit_holding_lock, follow_theme, mpsc, named_actor_loss,
    next_grid_point, oneshot, plugin_urls, product_hid_config, start_builtin_provider,
    startup_failed, stop_during_startup, wait_for_named_actor_loss, watch,
};

#[cfg(feature = "dev-harness")]
use super::{Duration, ObservedPeerRuntime, PeerRuntime, harness_fault, io, observe_lifecycle};

#[expect(
    clippy::too_many_lines,
    reason = "the lifecycle order remains one auditable sequence"
)]
pub(crate) async fn coordinate<H: HidTransport>(
    roots: myxstream_core::roots::Roots,
    socket: BoundSocket,
    seams: ProductSeams<H>,
    startup_problems: Vec<myxstream_ipc::dto::deck::status::DeckStoreStatus>,
    closing: Arc<AtomicBool>,
    mut stop: watch::Receiver<bool>,
) -> u8 {
    let socket_path = socket.path().to_path_buf();
    if *stop.borrow() {
        let _closed = socket.close();
        return EXIT_OK;
    }

    let ProductSeams {
        renderer,
        clock,
        hid,
        desktop,
        desktop_actions,

        plugin_spawn,
        sound,
        theme,
        #[cfg(feature = "dev-harness")]
        peer_observer,
    } = seams;
    let theme_source = Arc::clone(&theme); // clone: the change-following task reads the same source.
    let blocking_roots = roots.clone(); // clone: the startup worker owns all disk-bound store admission and GC.
    let mut startup = tokio::task::spawn_blocking(move || {
        #[cfg(feature = "dev-harness")]
        if let Some(delay) = std::env::var_os("MYXSTREAM_DECK_HARNESS_STARTUP_STORE_DELAY_MS")
            .and_then(|value| value.to_str().and_then(|value| value.parse::<u64>().ok()))
        {
            std::thread::sleep(Duration::from_millis(delay));
        }
        let (catalog, settings, mut problems, mut writer) =
            crate::engine::catalog::load_catalog_for_serve(&blocking_roots, startup_problems)
                .map_err(|error| error.to_string())?;
        // clone: catalogue and asset stores retain the same resolved roots independently.
        let library = match Library::load(blocking_roots.clone()) {
            Ok(library) => library,
            Err(error) => {
                tracing::error!(
                    target: "myxstream_deckd::lifecycle",
                    ?error,
                    "asset index could not be opened; serving bundled fallback"
                );
                Library::degraded(blocking_roots.clone()) // clone: the degraded library keeps its own roots.
            }
        };
        let (cache_index, cache_failure) =
            crate::cache_index::CacheIndexOwner::load(blocking_roots.clone()); // clone: the cache owner retains the resolved roots.
        let (presentation, presentation_failure) =
            crate::presentation::PresentationStore::load(blocking_roots.clone()); // clone: the presentation owner retains the resolved roots.
        let derived_follow_theme = derive_follow_theme_if_loaded(&catalog, &settings, &problems);
        let (deck_settings, deck_settings_failure) =
            crate::deck_settings::SettingsStore::load(blocking_roots.clone(), derived_follow_theme); // clone: the machine-settings owner retains the resolved roots.
        let resources = Arc::new(ActionResourceStore::new(&blocking_roots));
        let gc = StartupGc::decide(&problems, library.is_degraded());
        let (resource_refs, asset_refs, asset_resource_refs) =
            catalog_references(&catalog, &settings);
        let mut new_problems = Vec::new();
        if let Some(reason) = library.load_failure() {
            new_problems.push(
                crate::engine::catalog::failed_store_status(
                    &blocking_roots,
                    Store::AssetIndex,
                    None,
                    reason,
                )
                .map_err(|error| error.to_string())?,
            );
        }
        if let Some(reason) = cache_failure {
            new_problems.push(
                crate::engine::catalog::failed_store_status(
                    &blocking_roots,
                    Store::CacheIndex,
                    None,
                    reason,
                )
                .map_err(|error| error.to_string())?,
            );
        }
        if let Some(reason) = presentation_failure {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                ?reason,
                "deckd presentation copy failed to load; using false"
            );
            new_problems.push(
                crate::engine::catalog::failed_store_status(
                    &blocking_roots,
                    Store::DeckdPresentation,
                    None,
                    reason,
                )
                .map_err(|error| error.to_string())?,
            );
        }
        if let Some(reason) = deck_settings_failure {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                ?reason,
                "deckd settings failed to load; following the theme"
            );
            new_problems.push(
                crate::engine::catalog::failed_store_status(
                    &blocking_roots,
                    Store::DeckdSettings,
                    None,
                    reason,
                )
                .map_err(|error| error.to_string())?,
            );
        }
        if !gc.resources {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                "action-resource startup GC skipped: deck_state failed admission",
            );
        } else if let Err(error) = resources.sweep_orphans(&resource_refs) {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                %error, "action-resource index unavailable; startup GC skipped",
            );
        }
        if !gc.assets {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                ?gc,
                "asset startup GC skipped because a reference source failed admission"
            );
        } else if let Err(error) = library.sweep_orphans(&asset_resource_refs, &asset_refs) {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                ?error, "asset startup GC skipped",
            );
        }
        crate::engine::catalog::add_startup_problems(&mut problems, &mut writer, new_problems);
        // The first theme read touches desktop theme files: keep it off the
        // async threads with the other startup file I/O.
        let theme = ProductTheme::new(theme);
        Ok::<_, String>((
            catalog,
            settings,
            problems,
            writer,
            library,
            Arc::new(cache_index),
            presentation,
            deck_settings,
            resources,
            theme,
        ))
    });
    let (
        catalog,
        settings,
        problems,
        writer,
        library,
        cache_index,
        presentation,
        deck_settings,
        resources,
        theme,
    ) = tokio::select! {
        result = &mut startup => match result {
            Ok(Ok(loaded)) => loaded,
            Ok(Err(error)) => return startup_failed(socket, format_args!("deck stores: {error}")),
            Err(error) => return startup_failed(socket, format_args!("deck store worker: {error}")),
        },
        changed = stop.changed() => {
            let _ = changed;
            return stop_during_startup(
                startup,
                TASK_STOP,
                || {
                    let _closed = socket.close();
                },
                exit_holding_lock,
            )
            .await;
        }
    };
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "stores-loaded");
    let (theme, initial_theme, theme_keys, theme_changes, theme_hints) = theme;
    let builtin_actions = match myxstream_actions_builtin::manifests::catalog() {
        Ok(catalogue) => catalogue,
        Err(error) => return startup_failed(socket, format_args!("built-in catalogue: {error}")),
    };
    let action_availability = Arc::new(ActionAvailability::new_inventory(&builtin_actions, None));
    let renderer_clock = Arc::clone(&clock); // clone: renderer previews and the runtime share the product clock.
    let renderer_action_availability = Arc::clone(&action_availability); // clone: renderer and package backend share one live availability view.
    let renderer = match RenderScheduler::new_with_brand(
        Arc::new(renderer),
        initial_theme,
        theme.follows_desktop(),
        Arc::new(library.clone()), // clone: renderer asset resolution and archive service share the loaded library.
    ) {
        // clone: page previews and the runtime share the product clock.
        Ok(renderer) => Arc::new(
            renderer
                .with_preview_clock(renderer_clock)
                .with_action_availability(renderer_action_availability),
        ),
        Err(error) => return startup_failed(socket, format_args!("render scheduler: {error:?}")),
    };
    renderer.set_follow_theme(deck_settings.follow_theme());
    let version = match Text::new(env!("CARGO_PKG_VERSION")) {
        Ok(version) => version,
        Err(error) => return startup_failed(socket, format_args!("server version: {error}")),
    };
    let server_config = ServerConfig::new(Channel::Deckd, AppId::Deck, version)
        .unwrap_or_else(|_| unreachable!("deck server config is static"));
    let methods = match crate::rpc::methods() {
        Ok(methods) => methods,
        Err(error) => return startup_failed(socket, format_args!("RPC methods: {error}")),
    };

    let (runtime_capabilities, runtime_commands) = DeviceRuntimeCapabilities::channel();
    let (refresh, refresh_rx) = DesktopSnapshotRefresh::channel();
    if let Err(error) = desktop_actions.start().await {
        tracing::warn!(
            target: "myxstream_deckd::lifecycle",
            %error, "desktop action observer unavailable",
        );
    }
    let sound = sound.start();
    let audio_endpoint = Endpoint::daemon(Daemon::Audio, &roots);
    let connector = Arc::new(SocketConnector::new(audio_endpoint));
    let mut audio = AudioPeer::new(connector);
    #[cfg(feature = "dev-harness")]
    if let Some(observer) = peer_observer.as_ref() {
        observer.attach_audio(audio.handle());
    }
    let capabilities = Arc::new(ProductCapabilities {
        audio: audio.handle(),
        desktop: DesktopActions::new(
            // clone: lifecycle and the desktop capability share the process-backed actions.
            Arc::clone(&desktop_actions),
            // clone: lifecycle retains the matching receiver for the snapshot actor.
            refresh.clone(),
            // clone: desktop visibility writes and the runtime capability share one actor.
            Arc::clone(&runtime_capabilities) as Arc<dyn HostCapability>,
        ),
        runtime: Arc::clone(&runtime_capabilities), // clone: capabilities and the runtime actor share one command edge.
        sound: Arc::clone(&sound.capability), // clone: lifecycle retains the sound actor for bounded shutdown.
        clock: RuntimeClockCapability {
            clock: Arc::clone(&clock), // clone: built-in actions share the product clock with the runtime.
        },
    });
    let (builtin, host_tx) = match start_builtin_provider(
        capabilities,
        audio.controls(),
        desktop_actions.media_snapshot(),
        Arc::clone(&clock), // clone: the provider validates zones against the shared clock.
    ) {
        Ok(host) => host,
        Err(error) => {
            let status = startup_failed(socket, format_args!("built-in provider: {error}"));
            sound.owner.shutdown().await;
            return status;
        }
    };
    // clone: SDK settings retain resolved roots for the daemon lifetime.
    let sdk_settings = Arc::new(StoreSettings::new(Arc::new(roots.clone())));
    let (notices_tx, notices_rx) = mpsc::channel::<HostNotice>(256);
    let sdk = match SdkProvider::start(
        sdk_settings as Arc<dyn SettingsBackend>,
        notices_tx,
        theme_hints.subscribe(),
    ) {
        Ok(provider) => Arc::new(provider),
        Err(error) => {
            let status = startup_failed(socket, format_args!("SDK provider: {error}"));
            let _stopped = builtin.shutdown().await;
            sound.owner.shutdown().await;
            return status;
        }
    };
    let provider_list: Vec<Arc<dyn ActionProvider>> = vec![
        Arc::<BuiltinProvider>::clone(&builtin), // clone: the registry and lifecycle both retain the built-in provider.
        Arc::<SdkProvider>::clone(&sdk), // clone: the registry and plugin backend share the SDK provider.
    ];
    let providers = Arc::new(ProviderRegistry::new(provider_list.clone())); // clone: engine/runtime retain the same provider actors.
    let engine = match crate::engine::spawn_loaded(
        catalog,
        settings,
        problems,
        Box::new(writer),
        Arc::<ProviderRegistry>::clone(&providers), // clone: engine and runtime share the provider registry.
    ) {
        Ok(engine) => {
            // The live deck path applies dial faces contracts as previews do.
            action_availability.set_face_contract(engine.handle().action_contract());
            engine
        }
        Err(error) => {
            let status = startup_failed(socket, format_args!("deck engine: {error}"));
            drop(providers);
            drop(provider_list);
            drop(sdk);
            let _stopped = builtin.shutdown().await;
            sound.owner.shutdown().await;
            return status;
        }
    };
    let engine_handle = engine.handle();
    let archive = ArchiveService::new(
        roots.clone(),         // clone: archive transactions retain resolved roots.
        engine_handle.clone(), // clone: archive mutations use the same engine actor as RPC.
        library.clone(),       // clone: archive import and rendering share the asset library.
    )
    .with_production_format3(theme_keys, theme.follows_desktop())
    .with_deck_settings(Arc::clone(&deck_settings)); // clone: archive export and RPC share the process setting.

    let (bridge, devices, events) = HidBridge::new(128);
    let bridge = Arc::new(bridge);
    let mut hid_service =
        HidService::prepare(hid, Arc::clone(&bridge) as Arc<_>, product_hid_config()); // clone: HID publisher and runtime share the bridge.
    let submitter = Arc::new(hid_service.submitter());
    let raw_runtime: Arc<dyn crate::device_runtime::RuntimeOutput> =
        Arc::clone(&submitter) as Arc<_>; // clone: both router delegates share the HID queue.
    let raw_frames: Arc<dyn FrameOutput> = Arc::clone(&submitter) as Arc<_>; // clone: both router delegates share the HID queue.
    let (runtime_output, frame_output) =
        crate::device_runtime::virtual_outputs(raw_runtime, raw_frames);
    let frames = Arc::new(LiveFrameScheduler::new(frame_output));
    let brightness = BrightnessCoalescer::new();
    let mut runtime = DeviceRuntime::spawn_joined(
        engine_handle.clone(), // clone: runtime and archive/RPC share the engine actor.
        Arc::clone(&bridge), // clone: runtime consumes the bridge while lifecycle retains it for reapply.
        devices,
        events,
        runtime_output,
        clock,
        provider_list,
        Arc::clone(&renderer), // clone: runtime and RPC previews share the scheduler.
        frames,
        RuntimeJoin {
            host: Some(host_tx),
            commands: Some(runtime_commands),
            brightness: Some(Arc::clone(&brightness)), // clone: runtime writes and RPC shutdown flush share the coalescer.
            theme: Some(theme),
            presentation: Some(Arc::clone(&presentation)), // clone: runtime saves the same copy that online restore owns.
            plugin_keys: crate::device_runtime::PluginKeys::open(roots.data_dir().to_path_buf())
                .await,
        },
    );
    let runtime_view = runtime.runtime();
    runtime_view.install_control_test_desktop(Arc::clone(&desktop)); // clone: the sampler remains owned by the desktop task below.
    if runtime_view
        .set_follow_theme(deck_settings.follow_theme())
        .await
        .is_err()
    {
        return startup_failed(
            socket,
            format_args!("deck runtime: follow-theme initialisation"),
        );
    }
    #[cfg(feature = "dev-harness")]
    if let Some(observer) = peer_observer.as_ref() {
        observer.attach_runtime(Arc::clone(&runtime_view)); // clone: harness queries the same bounded runtime projection.
    }
    let desktop_runtime: Arc<dyn DesktopRuntime> = Arc::clone(&runtime_view) as Arc<_>; // clone: desktop sources and RPC share the runtime projection.
    // The skin source's change stream feeds the runtime's
    // theme; aborted and joined before the runtime stops.
    let theme_task = tokio::spawn(follow_theme(
        theme_source,
        theme_changes,
        theme_hints,
        Arc::clone(&desktop_runtime), // clone: the theme follower nudges the same runtime.
    ));
    let service_desktop = Arc::clone(&desktop); // clone: RPC application lookups share the snapshot source and its five-second scan.
    let mut desktop_sources = DesktopSources::spawn_joined(
        desktop,
        Arc::new(EngineContexts(engine_handle.clone())), // clone: context source and runtime retain the engine independently.
        desktop_runtime,
        refresh,
        refresh_rx,
    );
    let mut actor_lost = false;
    let mut stopping = closing.load(Ordering::SeqCst) || *stop.borrow();
    #[cfg(feature = "dev-harness")]
    if !stopping
        && std::env::var_os("MYXSTREAM_DECK_HARNESS_STARTUP_PAUSE").as_deref()
            == Some(std::ffi::OsStr::new("before-ready"))
    {
        observe_lifecycle(peer_observer.as_ref(), "startup-paused");
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(30)) => {}
            changed = stop.changed() => {
                let _ = changed;
                stopping = true;
            }
            actor = wait_for_named_actor_loss(&engine, Some(&runtime), sdk.as_ref(), None, None) => {
                tracing::error!(
                    target: "myxstream_deckd::lifecycle",
                    actor, "named deckd actor stopped during startup",
                );
                actor_lost = true;
                closing.store(true, Ordering::SeqCst);
                stopping = true;
            }
        }
    }
    if !stopping {
        tokio::select! {
            _first_lock = desktop_sources.first_lock() => {}
            changed = stop.changed() => {
                let _ = changed;
                stopping = true;
            }
            actor = wait_for_named_actor_loss(&engine, Some(&runtime), sdk.as_ref(), None, None) => {
                tracing::error!(
                    target: "myxstream_deckd::lifecycle",
                    actor, "named deckd actor stopped during startup",
                );
                actor_lost = true;
                closing.store(true, Ordering::SeqCst);
                stopping = true;
            }
        }
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "desktop-first-lock");

    let plugin_runtime = Arc::new(DeckPluginRuntime::new(
        Arc::clone(&providers), // clone: plugin runtime refresh and device runtime share the provider registry.
        runtime.plugin_provider_refresh(),
    ));
    let domain = Arc::new(RealPluginDomain::new(
        engine_handle.clone(), // clone: plugin domain mutations use the shared engine actor.
        library.clone(),       // clone: plugin domain and online restore share the asset owner.
        Arc::clone(&resources), // clone: domain and backend share resource ownership.
        Arc::clone(&sdk),      // clone: domain and backend share SDK state.
    ));
    let events_sink = Arc::new(LiveEvents::default());
    let mut failed = false;
    let (installed_owner, installed_host) =
        match crate::plugin_host::installed::Owner::start(crate::plugin_host::installed::Seams {
            // clone: the worker or store keeps its own resolved roots.
            roots: roots.clone(),
            sdk: Arc::clone(&sdk), // clone: installed and retained paths use the same SDK provider.
            spawner: plugin_spawn,
            // clone: the installed host retains this value across the operation.
            library: library.clone(),
            domain: Arc::clone(&domain), // clone: RPC inspectors and the installed owner share profile operations.
            // clone: the installed host retains this value across the operation.
            engine: engine_handle.clone(),
            display: Arc::clone(&action_availability), // clone: live rendering reads the installed inventory.
            runtime: Arc::clone(&plugin_runtime) as Arc<dyn PluginRuntimeHook>, // clone: both paths refresh device contexts.
            events: Arc::clone(&events_sink) as Arc<dyn PluginEventSink>, // clone: both paths publish to the shared hub.
            shutdown: stop.clone(), // clone: the Node.js probe observes daemon stop before readiness.
            #[cfg(test)]
            stage_probe: None,
            #[cfg(test)]
            stop_probe: None,
            #[cfg(test)]
            install_timeout: None,
        })
        .await
        {
            Ok((owner, host)) => (Some(owner), Some(host)),
            Err(_) => (None, None),
        };
    let pages = installed_host.as_ref().map(|host| {
        // clone: the installed host and inspector backend share the endpoint.
        host.pages.clone()
    });
    let backend = Arc::new(
        StoreBackend::new(
            roots.clone(), // clone: inspector resources and settings restore retain resolved roots.
            engine_handle.clone(), // clone: inspector replies use the engine's revision.
            Arc::clone(&sdk), // clone: inspector operations and the installed host share the provider.
            domain,
            Arc::<LiveEvents>::clone(&events_sink), // clone: inspector notices use the deckd hub.
            Arc::clone(&closing), // clone: settings recovery follows the shutdown fence.
        )
        .with_page_endpoint(pages),
    );
    let archive = archive.with_plugin_store(Arc::clone(&backend)); // clone: device restore shares the SDK settings reload owner.
    let url_opener = Arc::clone(&desktop_actions); // clone: the worker owns the desktop seam.
    let notice_task = tokio::spawn(plugin_urls::run(notices_rx, url_opener));
    let service_engine = engine_handle.clone(); // clone: the service closure owns its engine handle.
    let service_renderer: Arc<dyn RenderSeam> = renderer;
    let service_runtime: Arc<dyn RuntimeView> = Arc::clone(&runtime_view) as Arc<_>; // clone: the service closure owns its runtime view.
    let service_backend = Arc::clone(&backend); // clone: RPC and lifecycle share inspector ownership.
    let service_store_owners: Arc<dyn crate::rpc::StoreOwners> = Arc::new(
        crate::online_restore::ProductStoreOwners::new(
            roots.clone(),            // clone: online restore retains resolved store roots.
            library.clone(),          // clone: archive/render and restore share the asset owner.
            Arc::clone(&cache_index), // clone: service and startup retain the cache owner.
            // clone: online restore and inspectors retain the SDK backend.
            Some(Arc::clone(&backend) as Arc<dyn crate::online_restore::PluginStoreOwner>),
        )
        .with_presentation(
            Arc::clone(&presentation), // clone: M56 and restore share the presentation owner.
            Arc::clone(&runtime_view) as Arc<dyn RuntimeView>, // clone: restore applies the saved value through the runtime actor.
        )
        // clone: restore ownership and lifecycle startup share the machine settings store.
        .with_deck_settings(Arc::clone(&deck_settings)),
    );
    let service_events = Arc::clone(&events_sink); // clone: service creation attaches the live hub to the backend sink.
    let service_brightness = Arc::clone(&brightness); // clone: RPC and lifecycle share pending persistence.
    let service_sound_preview = Arc::clone(&sound.preview); // clone: RPC and lifecycle share the preview owner.
    let service_system_cue = Arc::clone(&sound.cue); // clone: RPC and lifecycle share the sound actor.
    let service_deck_settings = Arc::clone(&deck_settings); // clone: RPC and online restore share the machine setting.
    let service_desktop_actions = Arc::clone(&desktop_actions); // clone: RPC hotkey lookups and action presses share the process seam.
    let application_source: Arc<crate::rpc::ApplicationSource> = Arc::new(move || {
        let (applications, browsers) = service_desktop.applications();
        (applications, browsers, service_desktop.ai_usage_agents())
    });
    let server = match Server::new_with(server_config, methods, move |hub| {
        let _attached = service_events.attach(hub.clone()); // clone: event sink and service retain the same hub.
        let mut service = DeckService::new_with_brightness(
            service_engine,
            hub,
            service_renderer,
            service_runtime,
            service_brightness,
        );
        service = service.with_sound_preview(service_sound_preview);
        service = service.with_system_cue(service_system_cue);
        service = service.with_deck_settings(service_deck_settings);
        service = service.with_application_source(application_source);
        service = service.with_desktop_actions(service_desktop_actions);
        let plugins = match installed_host {
            Some(installed) => PluginHost::new(service_backend).with_installed(installed),
            None => PluginHost::unavailable(),
        };
        service = service.with_plugins(plugins);
        service = service.with_store_owners(service_store_owners);
        let _archive = service.install_archive(archive);
        Arc::new(service)
    }) {
        Ok(server) => Some(server),
        Err(error) => {
            tracing::error!(
                target: "myxstream_deckd::lifecycle",
                %error, "deckd startup failed: RPC server",
            );
            failed = true;
            None
        }
    };
    let service = server.as_ref().map(Server::service);
    stopping |= closing.load(Ordering::SeqCst) || *stop.borrow();
    if !failed && !stopping {
        #[cfg(feature = "dev-harness")]
        let started = if harness_fault("hid-start") {
            Err(io::Error::other(
                "harness fault: HID worker refused to start",
            ))
        } else {
            hid_service.start()
        };
        #[cfg(not(feature = "dev-harness"))]
        let started = hid_service.start();
        if let Err(error) = started {
            tracing::error!(
                target: "myxstream_deckd::lifecycle",
                %error, "deckd startup failed: HID worker",
            );
            failed = true;
        }
    }
    if !failed
        && !stopping
        && let Some(actor) = named_actor_loss(
            &engine,
            Some(&runtime),
            sdk.as_ref(),
            Some(&hid_service),
            None,
        )
    {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            actor, "named deckd actor stopped during startup",
        );
        actor_lost = true;
        closing.store(true, Ordering::SeqCst);
        stopping = true;
    }
    stopping |= closing.load(Ordering::SeqCst) || *stop.borrow();
    let listener = if failed || stopping {
        let _closed = socket.close();
        None
    } else {
        match socket.listen() {
            Ok(listener) => Some(listener),
            Err(error) => {
                tracing::error!(
                    target: "myxstream_deckd::lifecycle",
                    %error, "deckd listen failed",
                );
                failed = true;
                None
            }
        }
    };
    let (mut server_task, server_stop) = if let (Some(listener), Some(server)) = (listener, server)
    {
        let (server_stop, server_stopped) = oneshot::channel();
        let server_task = tokio::spawn(server.serve(listener, async move {
            let _stopped = server_stopped.await;
        }));
        (Some(server_task), Some(server_stop))
    } else {
        (None, None)
    };
    if !failed && !stopping {
        // Re-apply the device set after listen, even
        // when the HID callback happened during plugin restore.
        bridge.reapply_devices();
        tokio::select! {
            result = runtime.wait_ready() => {
                if let Err(error) = result {
                    tracing::warn!(
                        target: "myxstream_deckd::lifecycle",
                        ?error, "initial deck render did not settle before the readiness bound",
                    );
                }
            }
            changed = stop.changed() => {
                let _ = changed;
                stopping = true;
            }
            actor = wait_for_named_actor_loss(&engine, None, sdk.as_ref(), Some(&hid_service), None) => {
                tracing::error!(
                    target: "myxstream_deckd::lifecycle",
                    actor, "named deckd actor stopped during startup",
                );
                actor_lost = true;
                closing.store(true, Ordering::SeqCst);
                stopping = true;
            }
        }
    }
    let mut audio_bridge = None;
    #[cfg(feature = "dev-harness")]
    let mut harness_plugins = None;
    if !failed && !stopping {
        #[cfg(feature = "dev-harness")]
        if let Some(observer) = peer_observer.as_ref() {
            harness_plugins = Some(observer.attach_plugins(
                Arc::clone(&sdk), // clone: the harness uses the live SDK provider.
                roots.state_dir().to_path_buf(),
                roots.data_dir().to_path_buf(),
            ));
        }
        // The peer is deliberately the final component and never delays
        // readiness while it reconnects to audiod.
        audio.start();
        #[cfg(feature = "dev-harness")]
        if harness_fault("audio-peer") {
            audio.abort_for_harness();
        }
        #[cfg(feature = "dev-harness")]
        let peer_runtime: Arc<dyn PeerRuntime> = peer_observer.as_ref().map_or_else(
            // clone: the bridge owns its runtime projection handle.
            || Arc::clone(&runtime_view) as Arc<dyn PeerRuntime>,
            |observer| {
                Arc::new(ObservedPeerRuntime {
                    // clone: the observed bridge owns the primary runtime projection.
                    primary: Arc::clone(&runtime_view) as Arc<dyn PeerRuntime>,
                    // clone: the observed bridge owns its observer handle.
                    observer: Arc::clone(observer),
                }) as Arc<dyn PeerRuntime>
            },
        );
        #[cfg(not(feature = "dev-harness"))]
        let peer_runtime = runtime_view;
        audio_bridge = Some(audio.bridge(peer_runtime));
        tracing::info!(
            target: "myxstream_deckd::lifecycle",
            socket = %socket_path.display(), "myxstream-deckd ready",
        );
        #[cfg(feature = "dev-harness")]
        observe_lifecycle(peer_observer.as_ref(), "ready");
        if let Some(server_task) = server_task.as_mut() {
            // The health check runs on a 50 ms grid from here, as a polling
            // interval would, but only after an actor has signalled its exit:
            // a loss is still reported at the first grid point after the
            // actor ended. The first pass runs at once, as the interval's
            // first tick did. A pass that finds nothing lost (the task's
            // exit signal can precede its finished state) waits for the next
            // grid point, and so on until the loss is seen.
            let mut exits = ActorExits::new(&engine, &runtime, sdk.as_ref(), &audio);
            let origin = tokio::time::Instant::now();
            let mut health_due = Some(origin);
            loop {
                tokio::select! {
                    _ = stop.changed() => break,
                    result = &mut *server_task => {
                        failed = true;
                        match result {
                            Ok(Ok(())) => tracing::warn!(
                                target: "myxstream_deckd::lifecycle",
                                "deckd IPC server stopped before a signal",
                            ),
                            Ok(Err(error)) => tracing::error!(
                                target: "myxstream_deckd::lifecycle",
                                %error, "deckd IPC server failed",
                            ),
                            Err(error) => tracing::error!(
                                target: "myxstream_deckd::lifecycle",
                                %error, "deckd IPC task failed",
                            ),
                        }
                        break;
                    }
                    () = exits.first(), if health_due.is_none() => {
                        health_due = Some(next_grid_point(
                            origin,
                            HEALTH_PERIOD,
                            tokio::time::Instant::now(),
                        ));
                    }
                    () = tokio::time::sleep_until(health_due.unwrap_or(origin)), if health_due.is_some() => {
                        health_due = None;
                        let lost = named_actor_loss(
                            &engine,
                            Some(&runtime),
                            sdk.as_ref(),
                            Some(&hid_service),
                            Some(&audio),
                        );
                        if let Some(actor) = lost {
                            tracing::error!(
                                target: "myxstream_deckd::lifecycle",
                                actor, "named deckd actor stopped unexpectedly",
                            );
                            actor_lost = true;
                            closing.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "dev-harness")]
    if let Some(owner) = harness_plugins
        && let Err(error) = owner.stop().await
    {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            %error, "native plugin harness stop failed",
        );
        failed = true;
    }
    match tokio::time::timeout(TASK_STOP, brightness.flush(&engine_handle)).await {
        Ok(Ok(())) => {}
        Ok(Err(error @ crate::error::DeckError::StoreNotLoaded { .. })) => {
            tracing::warn!(
                target: "myxstream_deckd::lifecycle",
                ?error,
                "brightness persistence flush refused by an unarmed settings store"
            );
        }
        Ok(Err(error)) => {
            tracing::error!(
                target: "myxstream_deckd::lifecycle",
                ?error, "brightness persistence flush failed",
            );
            failed = true;
        }
        Err(_) => {
            tracing::error!(
                target: "myxstream_deckd::lifecycle",
                "brightness persistence flush timed out",
            );
            failed = true;
        }
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "brightness-flushed");
    if tokio::time::timeout(TASK_STOP, backend.close_inspectors())
        .await
        .is_err()
    {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            "property inspector shutdown timed out",
        );
        failed = true;
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "inspectors-closed");
    theme_task.abort();
    let _theme_joined = theme_task.await;
    if !runtime.stop_bounded(TASK_STOP).await {
        tracing::error!(target: "myxstream_deckd::lifecycle", "deck runtime stop timed out");
        failed = true;
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "runtime-stopped");
    if let Err(error) = builtin.shutdown().await {
        tracing::warn!(
            target: "myxstream_deckd::lifecycle",
            %error, "built-in provider shutdown failed",
        );
        failed = true;
    }
    if tokio::time::timeout(TASK_STOP, desktop_actions.shutdown())
        .await
        .is_err()
    {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            "desktop action observer stop timed out",
        );
        failed = true;
    }
    if tokio::time::timeout(TASK_STOP, desktop_sources.stop())
        .await
        .is_err()
    {
        tracing::error!(target: "myxstream_deckd::lifecycle", "desktop source stop timed out");
        failed = true;
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "desktop-stopped");
    if let Some(audio_bridge) = audio_bridge
        && tokio::time::timeout(TASK_STOP, audio_bridge.stop())
            .await
            .is_err()
    {
        tracing::error!(target: "myxstream_deckd::lifecycle", "audio bridge stop timed out");
        failed = true;
    }
    if tokio::time::timeout(TASK_STOP, audio.stop()).await.is_err() {
        tracing::error!(target: "myxstream_deckd::lifecycle", "audio peer stop timed out");
        failed = true;
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "audio-stopped");
    if let Some(owner) = installed_owner
        && let Err(error) = owner.close().await
    {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            %error, "installed plugin host stop failed",
        );
        failed = true;
    }
    backend.shutdown().await;
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "plugin-host-stopped");
    notice_task.abort();
    let _notice_joined = notice_task.await;
    sound.owner.shutdown().await;
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "sound-stopped");

    // IPC stops only after contexts, plugins and render owners.
    if let Some(server_stop) = server_stop {
        let _sent = server_stop.send(());
    }
    if let Some(mut server_task) = server_task
        && !server_task.is_finished()
        && tokio::time::timeout(SERVER_STOP, &mut server_task)
            .await
            .is_err()
    {
        tracing::error!(target: "myxstream_deckd::lifecycle", "deckd IPC shutdown timed out");
        server_task.abort();
        let _aborted = server_task.await;
        failed = true;
    }
    drop(service);
    drop(backend);
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "ipc-stopped");
    hid_service.stop();
    let hid_join = tokio::task::spawn_blocking(move || hid_service.join());
    if tokio::time::timeout(TASK_STOP, hid_join).await.is_err() {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            "HID backend stop timed out; exiting before releasing the instance lock",
        );
        std::process::exit(i32::from(EXIT_FAILURE));
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "hid-stopped");
    if !engine.stop_bounded(TASK_STOP).await {
        tracing::error!(
            target: "myxstream_deckd::lifecycle",
            "deck catalog stop timed out; exiting before releasing the instance lock",
        );
        std::process::exit(i32::from(EXIT_FAILURE));
    }
    #[cfg(feature = "dev-harness")]
    observe_lifecycle(peer_observer.as_ref(), "engine-stopped");
    drop(providers);
    drop(sdk);
    drop(builtin);
    if actor_lost {
        EXIT_ACTOR_LOST
    } else if failed {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}
