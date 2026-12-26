//! Background Tokio MTA runtime bridge between `buds-transport`, Xiaomi cloud catalog,
//! and the `WinUI` 3 STA UI thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buds_protocol::catalog::ProductCatalog;

use buds_protocol::commands::{
    RESET_CUSTOM_EQ_VALUE, config_id, encode_preview_custom_eq_value, encode_scene_activate,
    encode_scene_value, encode_select_custom_eq_mode, encode_set_custom_eq_value,
    parse_bluetooth_info_96k_blocked, parse_find_device, parse_fit_test_notify, parse_noise_level,
    parse_wear_status,
};
use buds_protocol::models::{
    CommuteMode, EqBand, EqPreset, FindTarget, FitQuality, FitTestEvent, FitTestKind, NoiseMode,
    SoundScene, SpatialAudioMode, SpatialConfig, VoiceDetectionMode,
};
use buds_transport::ble_adv::PassiveAdvertWatcher;
use buds_transport::ble_gatt::list_paired_devices_scan;
use buds_transport::conn_watch::ConnectionWatcher;
use buds_transport::session::BudsSession;
use buds_transport::{PairedDevice, SessionEvent, TransportError};
use tokio::sync::mpsc;

use crate::audio;
use crate::cloud;
use crate::state::AppMessage;

const NOISE_SLIDER_DEBOUNCE: Duration = Duration::from_millis(200);
const EQ_SLIDER_DEBOUNCE: Duration = Duration::from_millis(180);
const EQ_SAVE_DEBOUNCE: Duration = Duration::from_millis(650);
const NOTIF_VOL_DEBOUNCE: Duration = Duration::from_millis(180);
const FIT_TEST_AUDIO_FALLBACK_DELAY: Duration = Duration::from_millis(1200);
const FIT_TEST_TIMEOUT: Duration = Duration::from_millis(10500);
const POST_NOTIFY_SYNC_TIMEOUT_MS: u64 = 300;
const FIT_TEST_STOP_TIMEOUT_MS: u64 = 200;

/// How `0x0036` (`SCENE_RENDERING`) should be synchronized alongside a `0x001D` spatial write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialSceneSync {
    Unchanged,
    Activate(Option<SoundScene>),
    Clear,
}

/// Mutually-exclusive peer setting to clear before writing a primary config,
/// and restore if the primary write fails or is silently rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerClear {
    /// Standard boolean config TLV cleared with `[0]` and restored with `[1]`.
    Config(u16),
    /// Legacy adaptive ANC (`0x0B` level `3` on / `off_level` off) cleared with `off_level` and restored with `3`.
    LegacyAutoNoise { off_level: u8 },
}

/// Commands sent from the `WinUI` 3 UI thread to the background Bluetooth/cloud runtime.
#[derive(Debug, Clone)]
pub enum WorkerCommand {
    SyncCatalog,
    ClearCache,
    FetchDeviceImage {
        url: String,
    },
    RefreshDevices,
    Connect {
        device: PairedDevice,
        generation: u64,
    },
    Disconnect {
        generation: u64,
    },
    SetNoiseMode(NoiseMode),
    SetNoiseLevel {
        mode: NoiseMode,
        level: u8,
    },
    SetLegacyAutoNoise {
        enabled: bool,
        off_level: u8,
        clear_peer: Option<PeerClear>,
    },
    SetWearDetection(bool),
    WriteConfig {
        config_id: u16,
        value: Vec<u8>,
        /// Optional mutually-exclusive peer setting to clear before writing,
        /// and restore if the primary write fails or is silently rejected.
        clear_peer: Option<PeerClear>,
    },
    SetVoiceDetection(VoiceDetectionMode),
    SetNotificationVolume(u8),
    SetFindDevice(Option<FindTarget>),
    SetEqPreset(EqPreset),
    PreviewCustomEq(Vec<EqBand>),
    SaveCustomEq(Vec<EqBand>),
    ResetCustomEq,
    SetCommuteMode(CommuteMode),
    SetSpatial {
        config: SpatialConfig,
        /// `Activate(scene)` activates a default `0x36` scene after enabling `0x1D`;
        /// `Clear` clears `0x36` (`[0x00]`) when turning Dimensional audio off.
        scene: SpatialSceneSync,
        /// Enforce `0x004A` 96 kHz block check when enabling Spatial Audio on affected models.
        check_96k_block: bool,
    },
    SetVirtualSurround(bool),
    SetSpatialAudioMode(SpatialAudioMode),
    SetScene(Option<SoundScene>),
    StartFitTest {
        kind: FitTestKind,
        fit_gen: u64,
    },
    CancelFitTest,
    RenameDevice {
        name: String,
        previous_name: String,
    },
    Shutdown,
}

/// Handle to the dedicated background Tokio + `WinRT` MTA worker thread.
#[derive(Debug)]
pub struct BluetoothBridge {
    cmd_tx: mpsc::UnboundedSender<(u64, WorkerCommand)>,
    latest_connect_gen: Arc<AtomicU64>,
    shutdown_done_rx: Option<std::sync::mpsc::Receiver<()>>,
    _worker: Option<std::thread::JoinHandle<()>>,
}

impl BluetoothBridge {
    /// Spawns the background Tokio runtime on an MTA thread and forwards updates via `on_msg`.
    pub fn spawn<F>(on_msg: F) -> Self
    where
        F: Fn(AppMessage) + Send + Sync + 'static,
    {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<(u64, WorkerCommand)>();
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let latest_connect_gen = Arc::new(AtomicU64::new(0));
        let worker_latest_gen = Arc::clone(&latest_connect_gen);

        let worker = std::thread::Builder::new()
            .name("buds-bluetooth-worker".into())
            .spawn(move || {
                #[cfg(windows)]
                {
                    let _ = windows_core::init_mta();
                }
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("failed to build Tokio runtime");

                rt.block_on(async move {
                    let on_msg = std::sync::Arc::new(on_msg);

                    let (adv_tx, mut adv_rx) = mpsc::unbounded_channel();
                    let _adv_watcher = match PassiveAdvertWatcher::start(adv_tx) {
                        Ok(watcher) => {
                            let on_adv_bg = std::sync::Arc::clone(&on_msg);
                            tokio::spawn(async move {
                                while let Some(adv) = adv_rx.recv().await {
                                    on_adv_bg(AppMessage::PassiveAdvertSeen {
                                        ble_address: adv.ble_address,
                                        edr_address: adv.advert.edr_address,
                                        vendor_id: adv.advert.vendor_id,
                                        product_id: adv.advert.product_id,
                                        battery: adv.advert.battery,
                                    });
                                }
                            });
                            Some(watcher)
                        }
                        Err(err) => {
                            tracing::debug!(%err, "passive BLE advert watcher unavailable");
                            None
                        }
                    };

                    let _conn_watcher = match ConnectionWatcher::start() {
                        Ok((watcher, mut conn_rx)) => {
                            let on_conn_bg = std::sync::Arc::clone(&on_msg);
                            tokio::spawn(async move {
                                while let Some(evt) = conn_rx.recv().await {
                                    on_conn_bg(AppMessage::OsDeviceConnectionChanged {
                                        device_id: evt.device_id,
                                        mac_address: evt.mac_address,
                                        transport: evt.transport,
                                        connected: evt.connected,
                                    });
                                }
                            });
                            Some(watcher)
                        }
                        Err(err) => {
                            tracing::debug!(%err, "OS Bluetooth connection watcher unavailable");
                            None
                        }
                    };

                    let _theme_watcher = start_theme_watcher(std::sync::Arc::clone(&on_msg));

                    run_worker_loop(&mut cmd_rx, worker_latest_gen, on_msg).await;
                    let _ = done_tx.send(());
                });
                rt.shutdown_timeout(Duration::from_millis(500));
            })
            .expect("failed to spawn Bluetooth worker thread");

        Self {
            cmd_tx,
            latest_connect_gen,
            shutdown_done_rx: Some(done_rx),
            _worker: Some(worker),
        }
    }

    pub fn send(&self, generation: u64, cmd: WorkerCommand) {
        match &cmd {
            WorkerCommand::Connect { generation, .. }
            | WorkerCommand::Disconnect { generation } => {
                self.latest_connect_gen
                    .fetch_max(*generation, Ordering::SeqCst);
            }
            _ => {}
        }
        let _ = self.cmd_tx.send((generation, cmd));
    }
}

impl Drop for BluetoothBridge {
    fn drop(&mut self) {
        // Signal the worker to stop any active ringing and close Bluetooth handles quietly,
        // waiting briefly (bounded) so stop packets flush without risking a UI-thread hang.
        audio::shutdown_audio();
        let _ = self.cmd_tx.send((0, WorkerCommand::Shutdown));
        if let Some(done_rx) = self.shutdown_done_rx.take() {
            let _ = done_rx.recv_timeout(Duration::from_millis(700));
        }
    }
}

struct DebounceSlot<T> {
    pending: Option<(T, tokio::time::Instant)>,
    delay: Duration,
}

impl<T> DebounceSlot<T> {
    fn new(delay: Duration) -> Self {
        Self {
            pending: None,
            delay,
        }
    }

    fn schedule(&mut self, value: T) {
        self.pending = Some((value, tokio::time::Instant::now() + self.delay));
    }

    fn clear(&mut self) {
        self.pending = None;
    }

    fn take(&mut self) -> Option<T> {
        self.pending.take().map(|(v, _)| v)
    }

    async fn wait(&self) {
        if let Some((_, at)) = &self.pending {
            tokio::time::sleep_until(*at).await;
        } else {
            std::future::pending::<()>().await;
        }
    }
}

struct WorkerTimers {
    pending_noise: DebounceSlot<(NoiseMode, u8)>,
    pending_eq_preview: DebounceSlot<Vec<EqBand>>,
    pending_eq_save: DebounceSlot<Vec<EqBand>>,
    pending_notif_vol: DebounceSlot<u8>,
    fit_audio_fallback: DebounceSlot<()>,
    fit_timeout: DebounceSlot<()>,
}

impl WorkerTimers {
    fn new() -> Self {
        Self {
            pending_noise: DebounceSlot::new(NOISE_SLIDER_DEBOUNCE),
            pending_eq_preview: DebounceSlot::new(EQ_SLIDER_DEBOUNCE),
            pending_eq_save: DebounceSlot::new(EQ_SAVE_DEBOUNCE),
            pending_notif_vol: DebounceSlot::new(NOTIF_VOL_DEBOUNCE),
            fit_audio_fallback: DebounceSlot::new(FIT_TEST_AUDIO_FALLBACK_DELAY),
            fit_timeout: DebounceSlot::new(FIT_TEST_TIMEOUT),
        }
    }

    fn clear_sliders(&mut self) {
        self.pending_noise.clear();
        self.pending_eq_preview.clear();
        self.pending_eq_save.clear();
        self.pending_notif_vol.clear();
    }

    fn clear_fit(&mut self) {
        self.fit_audio_fallback.clear();
        self.fit_timeout.clear();
    }

    fn clear_all(&mut self) {
        self.clear_sliders();
        self.clear_fit();
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveFitTest {
    kind: FitTestKind,
    fit_gen: u64,
    audio_started: bool,
}

struct WorkerCtx {
    session: Option<BudsSession>,
    connected_container_id: Option<u128>,
    generation: u64,
    latest_connect_gen: Arc<AtomicU64>,
    catalog: Arc<RwLock<Option<ProductCatalog>>>,
    catalog_gen: Arc<AtomicU64>,
    catalog_io_lock: Arc<std::sync::Mutex<()>>,
    active_find_target: Option<FindTarget>,
    active_fit_test: Option<ActiveFitTest>,
    evt_tx: mpsc::UnboundedSender<SessionEvent>,
    evt_rx: mpsc::UnboundedReceiver<SessionEvent>,
}

#[allow(clippy::too_many_lines)]
async fn run_worker_loop<F>(
    cmd_rx: &mut mpsc::UnboundedReceiver<(u64, WorkerCommand)>,
    latest_connect_gen: Arc<AtomicU64>,
    on_msg: std::sync::Arc<F>,
) where
    F: Fn(AppMessage) + Send + Sync + 'static,
{
    let (evt_tx, evt_rx) = mpsc::unbounded_channel::<SessionEvent>();
    let mut ctx = WorkerCtx {
        session: None,
        connected_container_id: None,
        generation: 0,
        latest_connect_gen,
        catalog: Arc::new(RwLock::new(cloud::load_cached_catalog())),
        catalog_gen: Arc::new(AtomicU64::new(0)),
        catalog_io_lock: Arc::new(std::sync::Mutex::new(())),
        active_find_target: None,
        active_fit_test: None,
        evt_tx,
        evt_rx,
    };
    let mut timers = WorkerTimers::new();

    loop {
        tokio::select! {
            Some(evt) = ctx.evt_rx.recv() => {
                let sync_noise = matches!(evt, SessionEvent::NoiseModeUpdated(_));
                let sync_commute = sync_noise
                    || matches!(evt, SessionEvent::ConfigNotified { config_id: config_id::NOISE_LEVEL, .. });
                if sync_commute {
                    timers.pending_noise.clear();
                }
                let fit_notify_event = if let Some(active) = ctx.active_fit_test
                    && let SessionEvent::ConfigNotified {
                        config_id,
                        ref value,
                    } = evt
                    && config_id == active.kind.result_config_id()
                {
                    parse_fit_test_notify(value)
                } else {
                    None
                };
                sync_active_find_from_event(&mut ctx.active_find_target, &evt);
                dispatch_session_event(ctx.generation, evt, &*on_msg);
                if let Some(fit_evt) = fit_notify_event {
                    handle_fit_notify(
                        fit_evt,
                        &mut ctx,
                        &mut timers.fit_audio_fallback,
                        &mut timers.fit_timeout,
                        &*on_msg,
                    )
                    .await;
                }
                if let Some(s) = ctx.session.as_mut() {
                    if sync_noise && cmd_rx.is_empty() {
                        read_and_emit_with_timeout(
                            s,
                            ctx.generation,
                            config_id::NOISE_LEVEL,
                            POST_NOTIFY_SYNC_TIMEOUT_MS,
                            &*on_msg,
                        )
                        .await;
                    }
                    if sync_commute
                        && cmd_rx.is_empty()
                        && s.is_config_verified(config_id::COMMUTING_IMMERSE)
                    {
                        read_and_emit_with_timeout(
                            s,
                            ctx.generation,
                            config_id::COMMUTING_IMMERSE,
                            POST_NOTIFY_SYNC_TIMEOUT_MS,
                            &*on_msg,
                        )
                        .await;
                    }
                }
            }
            Some((cmd_gen, cmd)) = cmd_rx.recv() => {
                let is_session_scoped = !matches!(
                    cmd,
                    WorkerCommand::SyncCatalog
                        | WorkerCommand::ClearCache
                        | WorkerCommand::FetchDeviceImage { .. }
                        | WorkerCommand::RefreshDevices
                        | WorkerCommand::Connect { .. }
                        | WorkerCommand::Disconnect { .. }
                        | WorkerCommand::Shutdown
                );
                if is_session_scoped && cmd_gen != ctx.generation {
                    tracing::debug!(
                        cmd_gen,
                        current_gen = ctx.generation,
                        "dropping stale worker command for superseded session"
                    );
                    continue;
                }
                match cmd {
                    WorkerCommand::Disconnect { generation } => {
                        if generation < ctx.generation {
                            continue;
                        }
                        audio::stop_playback();
                        timers.clear_all();
                        ctx.generation = generation;
                        ctx.active_find_target = None;
                        ctx.connected_container_id = None;
                        if let Some(active) = ctx.active_fit_test.take()
                            && let Some(s) = ctx.session.as_mut()
                        {
                            let _ = s
                                .set_ear_fit_test_with_timeout(
                                    active.kind,
                                    false,
                                    FIT_TEST_STOP_TIMEOUT_MS,
                                )
                                .await;
                        }
                        if let Some(s) = ctx.session.take() {
                            s.close_quiet().await;
                        }
                        reset_event_channel(&mut ctx);
                    }
                    WorkerCommand::Shutdown => {
                        audio::stop_playback();
                        timers.clear_fit();
                        if let Some(active) = ctx.active_fit_test.take()
                            && let Some(s) = ctx.session.as_mut()
                        {
                            let _ = s
                                .set_ear_fit_test_with_timeout(
                                    active.kind,
                                    false,
                                    FIT_TEST_STOP_TIMEOUT_MS,
                                )
                                .await;
                        }
                        if let Some(s) = ctx.session.take() {
                            s.close_quiet().await;
                        }
                        break;
                    }
                    WorkerCommand::StartFitTest { kind, fit_gen } => {
                        start_fit_test(
                            kind,
                            fit_gen,
                            &mut ctx,
                            &mut timers.fit_audio_fallback,
                            &mut timers.fit_timeout,
                            &*on_msg,
                        )
                        .await;
                    }
                    WorkerCommand::CancelFitTest => {
                        finish_fit_test(
                            &mut ctx,
                            &mut timers.fit_audio_fallback,
                            &mut timers.fit_timeout,
                            true,
                            None,
                            None,
                            &*on_msg,
                        )
                        .await;
                    }
                    WorkerCommand::SyncCatalog => {
                        let my_gen = ctx.catalog_gen.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                        let catalog_gen = Arc::clone(&ctx.catalog_gen);
                        let catalog_io_lock = Arc::clone(&ctx.catalog_io_lock);
                        let on_msg_bg = std::sync::Arc::clone(&on_msg);
                        let catalog_store = Arc::clone(&ctx.catalog);
                        tokio::spawn(async move {
                            let io_lock = Arc::clone(&catalog_io_lock);
                            let cached = tokio::task::spawn_blocking(move || {
                                let _io = io_lock
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                cloud::load_cached_catalog()
                            })
                            .await
                            .ok()
                            .flatten();
                            if catalog_gen.load(Ordering::SeqCst) != my_gen {
                                return;
                            }
                            if let Some(ref cat) = cached {
                                if let Ok(mut guard) = catalog_store.write() {
                                    *guard = Some(cat.clone());
                                }
                                on_msg_bg(AppMessage::CatalogLoaded {
                                    catalog: cat.clone(),
                                    is_final: false,
                                });
                            }
                            let seed = cached.unwrap_or_else(ProductCatalog::default);
                            fetch_and_persist_catalog(
                                seed,
                                my_gen,
                                catalog_gen,
                                catalog_io_lock,
                                catalog_store,
                                on_msg_bg,
                                "cloud catalog sync",
                            )
                            .await;
                        });
                    }
                    WorkerCommand::ClearCache => {
                        let my_gen = ctx.catalog_gen.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                        let catalog_gen = Arc::clone(&ctx.catalog_gen);
                        let catalog_io_lock = Arc::clone(&ctx.catalog_io_lock);
                        let catalog_store = std::sync::Arc::clone(&ctx.catalog);
                        let on_msg_bg = std::sync::Arc::clone(&on_msg);
                        tokio::spawn(async move {
                            let io_lock = Arc::clone(&catalog_io_lock);
                            let res = tokio::task::spawn_blocking(move || {
                                let _io = io_lock
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                cloud::clear_cache()
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("Clear cache task failed: {e}")));
                            let ok = res.is_ok();
                            if ok
                                && catalog_gen.load(Ordering::SeqCst) == my_gen
                                && let Ok(mut guard) = catalog_store.write()
                            {
                                *guard = None;
                            }
                            on_msg_bg(AppMessage::CacheCleared(res));
                            if ok && catalog_gen.load(Ordering::SeqCst) == my_gen {
                                fetch_and_persist_catalog(
                                    ProductCatalog::default(),
                                    my_gen,
                                    catalog_gen,
                                    catalog_io_lock,
                                    catalog_store,
                                    on_msg_bg,
                                    "cloud catalog sync after cache clear",
                                )
                                .await;
                            }
                        });
                    }
                    WorkerCommand::FetchDeviceImage { url } => {
                        let on_msg_bg = std::sync::Arc::clone(&on_msg);
                        tokio::spawn(async move {
                            let url_for_fetch = url.clone();
                            match tokio::task::spawn_blocking(move || {
                                cloud::fetch_or_load_image(&url_for_fetch)
                            })
                            .await
                            {
                                Ok(Ok(bytes)) => on_msg_bg(AppMessage::DeviceImageLoaded {
                                    url,
                                    bytes,
                                }),
                                Ok(Err(err)) => {
                                    tracing::debug!(%err, "device image fetch skipped");
                                    on_msg_bg(AppMessage::DeviceImageFailed { url });
                                }
                                Err(err) => {
                                    tracing::debug!(%err, "device image task failed");
                                    on_msg_bg(AppMessage::DeviceImageFailed { url });
                                }
                            }
                        });
                    }
                    WorkerCommand::SetNoiseLevel { mode, level } => {
                        timers.pending_noise.schedule((mode, level));
                    }
                    WorkerCommand::PreviewCustomEq(bands) => {
                        timers.pending_eq_preview.schedule(bands.clone());
                        timers.pending_eq_save.schedule(bands);
                    }
                    WorkerCommand::SetNotificationVolume(vol) => {
                        timers.pending_notif_vol.schedule(vol);
                    }
                    other => {
                        match &other {
                            WorkerCommand::Connect { generation, .. } => {
                                timers.clear_sliders();
                                if ctx.latest_connect_gen.load(Ordering::SeqCst) <= *generation {
                                    audio::stop_playback();
                                    timers.clear_fit();
                                }
                            }
                            WorkerCommand::SetNoiseMode(_)
                            | WorkerCommand::SetCommuteMode(_)
                            | WorkerCommand::SetLegacyAutoNoise { .. }
                            | WorkerCommand::WriteConfig {
                                config_id: config_id::SMART_DENOISE | config_id::AUTO_NOISE,
                                ..
                            } => {
                                timers.pending_noise.clear();
                            }
                            WorkerCommand::SetEqPreset(_)
                            | WorkerCommand::ResetCustomEq
                            | WorkerCommand::SetSpatial { .. }
                            | WorkerCommand::SetVirtualSurround(_)
                            | WorkerCommand::SetSpatialAudioMode(_) => {
                                timers.pending_eq_preview.clear();
                                timers.pending_eq_save.clear();
                            }
                            _ => {}
                        }
                        handle_command(other, &mut ctx, &*on_msg).await;
                    }
                }
            }
            () = timers.pending_noise.wait() => {
                if let Some((mode, level)) = timers.pending_noise.take() {
                    handle_command(
                        WorkerCommand::SetNoiseLevel { mode, level },
                        &mut ctx,
                        &*on_msg,
                    )
                    .await;
                }
            }
            () = timers.pending_eq_preview.wait() => {
                if let Some(bands) = timers.pending_eq_preview.take()
                    && !handle_preview_eq(bands, &mut ctx, &*on_msg).await
                {
                    timers.pending_eq_save.clear();
                }
            }
            () = timers.pending_eq_save.wait() => {
                if let Some(bands) = timers.pending_eq_save.take() {
                    handle_command(
                        WorkerCommand::SaveCustomEq(bands),
                        &mut ctx,
                        &*on_msg,
                    )
                    .await;
                }
            }
            () = timers.pending_notif_vol.wait() => {
                if let Some(vol) = timers.pending_notif_vol.take() {
                    handle_command(
                        WorkerCommand::SetNotificationVolume(vol),
                        &mut ctx,
                        &*on_msg,
                    )
                    .await;
                }
            }
            () = timers.fit_audio_fallback.wait() => {
                if timers.fit_audio_fallback.take().is_some()
                    && let Some(active) = ctx.active_fit_test.as_mut()
                    && !active.audio_started
                {
                    let container_id = ctx.connected_container_id;
                    let token = audio::reserve_playback_token();
                    tokio::task::spawn_blocking(move || {
                        if let Err(err_code) = audio::play_fit_test_cue(container_id, token) {
                            tracing::warn!(err_code, "fit test audio cue failed on fallback start");
                        }
                    });
                    active.audio_started = true;
                }
            }
            () = timers.fit_timeout.wait() => {
                if timers.fit_timeout.take().is_some() && ctx.active_fit_test.is_some() {
                    finish_fit_test(
                        &mut ctx,
                        &mut timers.fit_audio_fallback,
                        &mut timers.fit_timeout,
                        true,
                        None,
                        Some(
                            "Fit test timed out. Make sure both earphones are in your ears and set as your Windows audio output."
                                .into(),
                        ),
                        &*on_msg,
                    )
                    .await;
                }
            }
            res = async {
                if let Some(s) = ctx.session.as_mut() {
                    s.recv_unsolicited().await
                } else {
                    std::future::pending().await
                }
            } => {
                if let Err(err) = res {
                    tracing::warn!(%err, "control link closed while idle");
                    audio::stop_playback();
                    ctx.session = None;
                    ctx.connected_container_id = None;
                    ctx.active_find_target = None;
                    ctx.active_fit_test = None;
                    timers.clear_all();
                    reset_event_channel(&mut ctx);
                    on_msg(AppMessage::SessionDisconnected {
                        generation: ctx.generation,
                        reason: err.to_string(),
                    });
                }
            }
            else => {
                if let Some(s) = ctx.session.take() {
                    s.close_quiet().await;
                }
                break;
            }
        }
        if ctx.session.as_ref().is_some_and(BudsSession::is_closed) {
            audio::stop_playback();
            timers.clear_all();
            ctx.connected_container_id = None;
            ctx.active_find_target = None;
            ctx.active_fit_test = None;
            if let Some(s) = ctx.session.take() {
                s.close_quiet().await;
            }
            reset_event_channel(&mut ctx);
            on_msg(AppMessage::SessionDisconnected {
                generation: ctx.generation,
                reason: "transport closed".to_string(),
            });
        }
    }
}

async fn fetch_and_persist_catalog<F: Fn(AppMessage) + Send + Sync + 'static>(
    seed: ProductCatalog,
    my_gen: u64,
    catalog_gen: Arc<AtomicU64>,
    catalog_io_lock: Arc<std::sync::Mutex<()>>,
    catalog_store: Arc<RwLock<Option<ProductCatalog>>>,
    on_msg: Arc<F>,
    context_label: &'static str,
) {
    match tokio::task::spawn_blocking(move || cloud::sync_catalog(&seed)).await {
        Ok(Ok(updated)) => {
            if catalog_gen.load(Ordering::SeqCst) != my_gen {
                return;
            }
            let gen_for_save = Arc::clone(&catalog_gen);
            let updated_for_save = updated.clone();
            let persisted = tokio::task::spawn_blocking(move || {
                let _io = catalog_io_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if gen_for_save.load(Ordering::SeqCst) != my_gen {
                    return false;
                }
                cloud::save_cached_catalog(&updated_for_save);
                true
            })
            .await
            .unwrap_or(false);
            if !persisted || catalog_gen.load(Ordering::SeqCst) != my_gen {
                return;
            }
            if let Ok(mut guard) = catalog_store.write() {
                *guard = Some(updated.clone());
            }
            on_msg(AppMessage::CatalogLoaded {
                catalog: updated,
                is_final: true,
            });
        }
        Ok(Err(err)) => {
            tracing::debug!(%err, "{context_label} skipped");
            if catalog_gen.load(Ordering::SeqCst) == my_gen {
                on_msg(AppMessage::CatalogSyncFailed);
            }
        }
        Err(err) => {
            tracing::debug!(%err, "{context_label} task failed");
            if catalog_gen.load(Ordering::SeqCst) == my_gen {
                on_msg(AppMessage::CatalogSyncFailed);
            }
        }
    }
}

fn dispatch_session_event<F: Fn(AppMessage)>(generation: u64, evt: SessionEvent, on_msg: &F) {
    match evt {
        SessionEvent::Connected { transport, info } => {
            on_msg(AppMessage::SessionConnected {
                generation,
                transport,
                vid: info.vid,
                pid: info.pid,
                color_type: info.color_type,
                battery: info.battery,
            });
        }
        SessionEvent::BatteryUpdated(battery) => {
            on_msg(AppMessage::BatteryUpdated {
                generation,
                battery,
            });
        }
        SessionEvent::NoiseModeUpdated(mode) => {
            on_msg(AppMessage::NoiseModeUpdated { generation, mode });
        }
        SessionEvent::ConfigNotified { config_id, value } => {
            if !value.is_empty() {
                on_msg(AppMessage::ConfigUpdated {
                    generation,
                    config_id,
                    value,
                });
            }
        }
    }
}

fn sync_active_find_from_event(active_find_target: &mut Option<FindTarget>, evt: &SessionEvent) {
    if let SessionEvent::ConfigNotified {
        config_id: config_id::FIND_DEVICE,
        value,
    } = evt
        && let Some(ringing) = parse_find_device(value)
    {
        *active_find_target = ringing;
    }
}

/// Synchronously drains all buffered `SessionEvent`s so lifecycle events (such as
/// `SessionConnected` and `SessionDisconnected`) are always delivered strictly in order
/// before subsequent `ConfigUpdated` / `RunInfoLoaded` messages.
fn drain_session_events<F: Fn(AppMessage)>(
    generation: u64,
    active_find_target: &mut Option<FindTarget>,
    evt_rx: &mut mpsc::UnboundedReceiver<SessionEvent>,
    on_msg: &F,
) {
    while let Ok(evt) = evt_rx.try_recv() {
        sync_active_find_from_event(active_find_target, &evt);
        dispatch_session_event(generation, evt, on_msg);
    }
}

async fn read_and_emit<F: Fn(AppMessage)>(
    session: &mut BudsSession,
    generation: u64,
    id: u16,
    on_msg: &F,
) {
    emit_read_result(
        id,
        generation,
        session.read_configs(&[id]).await,
        false,
        on_msg,
    );
}

async fn read_and_emit_after_write<F: Fn(AppMessage)>(
    session: &mut BudsSession,
    generation: u64,
    id: u16,
    write_failed: bool,
    on_msg: &F,
) {
    emit_read_result(
        id,
        generation,
        session.read_configs(&[id]).await,
        write_failed,
        on_msg,
    );
}

async fn read_and_emit_with_timeout<F: Fn(AppMessage)>(
    session: &mut BudsSession,
    generation: u64,
    id: u16,
    timeout_ms: u64,
    on_msg: &F,
) {
    emit_read_result(
        id,
        generation,
        session.read_configs_with_timeout(&[id], timeout_ms).await,
        false,
        on_msg,
    );
}

fn emit_read_result<F: Fn(AppMessage)>(
    id: u16,
    generation: u64,
    res: Result<Vec<buds_protocol::tlv::DeviceConfigTlv>, buds_transport::TransportError>,
    revert_on_miss: bool,
    on_msg: &F,
) {
    match res {
        Ok(tlvs) => {
            let mut emitted_any = false;
            for tlv in tlvs {
                if tlv.value.is_empty() {
                    continue;
                }
                emitted_any = true;
                on_msg(AppMessage::ConfigUpdated {
                    generation,
                    config_id: tlv.config_id,
                    value: tlv.value,
                });
            }
            if !emitted_any && revert_on_miss {
                on_msg(AppMessage::ConfigRevert {
                    generation,
                    config_id: id,
                });
            }
        }
        Err(err) => {
            tracing::debug!(config_id = format_args!("0x{id:04X}"), %err, "config read skipped");
            if revert_on_miss {
                on_msg(AppMessage::ConfigRevert {
                    generation,
                    config_id: id,
                });
            }
        }
    }
}

fn emit_run_info<F: Fn(AppMessage)>(
    res: Result<buds_protocol::models::DeviceRunInfo, TransportError>,
    generation: u64,
    on_msg: &F,
) -> bool {
    match res {
        Ok(run_info) => {
            let wear_detection = run_info.wear_detection_enabled();
            on_msg(AppMessage::RunInfoLoaded {
                generation,
                wear_detection,
                anc_mode: run_info.anc_status.and_then(NoiseMode::from_u8),
                edr_address: run_info.edr_address,
                ble_address: run_info.ble_address,
            });
            wear_detection.is_some()
        }
        Err(err) => {
            tracing::debug!(%err, "run info read failed");
            false
        }
    }
}

async fn read_run_info_and_emit<F: Fn(AppMessage)>(
    session: &mut BudsSession,
    generation: u64,
    on_msg: &F,
) -> bool {
    emit_run_info(session.read_run_info().await, generation, on_msg)
}

fn reset_event_channel(ctx: &mut WorkerCtx) {
    let (evt_tx, evt_rx) = mpsc::unbounded_channel();
    ctx.evt_tx = evt_tx;
    ctx.evt_rx = evt_rx;
}

async fn abort_stale_session(ctx: &mut WorkerCtx, session: BudsSession) {
    session.close_quiet().await;
    reset_event_channel(ctx);
}

#[allow(clippy::too_many_lines)]
async fn connect_and_probe<F: Fn(AppMessage)>(
    device: &PairedDevice,
    generation: u64,
    ctx: &mut WorkerCtx,
    on_msg: &F,
) {
    let prev_gen = ctx.generation;
    ctx.generation = generation;
    ctx.connected_container_id = None;
    ctx.active_find_target = None;
    if let Some(active) = ctx.active_fit_test.take()
        && let Some(prev) = ctx.session.as_mut()
    {
        let _ = prev
            .set_ear_fit_test_with_timeout(active.kind, false, FIT_TEST_STOP_TIMEOUT_MS)
            .await;
    }
    if let Some(prev) = ctx.session.take() {
        prev.close_quiet().await;
        let mut ignored_find = None;
        drain_session_events(prev_gen, &mut ignored_find, &mut ctx.evt_rx, on_msg);
    }
    reset_event_channel(ctx);
    match BudsSession::connect_device(device, ctx.evt_tx.clone()).await {
        Ok((mut s, info)) => {
            if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                abort_stale_session(ctx, s).await;
                return;
            }
            drain_session_events(
                generation,
                &mut ctx.active_find_target,
                &mut ctx.evt_rx,
                on_msg,
            );
            let run_info_res = s.read_run_info().await;
            drain_session_events(
                generation,
                &mut ctx.active_find_target,
                &mut ctx.evt_rx,
                on_msg,
            );
            emit_run_info(run_info_res, generation, on_msg);
            if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                abort_stale_session(ctx, s).await;
                return;
            }

            // Sync host Unix clock (0x0028, DeviceConfigTime) on connect.
            if let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH)
                && let Ok(unix_secs) = u32::try_from(elapsed.as_secs())
            {
                let _ = s.sync_device_time(unix_secs).await;
            }

            let cloud_device = ctx.catalog.read().ok().and_then(|guard| {
                guard.as_ref().and_then(|cat| {
                    info.vid
                        .zip(info.pid)
                        .and_then(|(v, p)| cat.find_by_vid_pid(v, p))
                        .or_else(|| cat.find_by_name(&device.name))
                        .cloned()
                })
            });

            let probe_ids = [
                config_id::NOISE_LEVEL,
                config_id::WEAR_STATUS,
                config_id::FIT_CAPABILITY,
                config_id::FIND_DEVICE,
                config_id::BLUETOOTH_INFO,
                config_id::EQ_PRESET,
                config_id::CUSTOM_EQ,
                config_id::SPATIAL_AUDIO_CONFIG,
                config_id::DOLBY_AUDIO_SPATIAL_MODE,
                config_id::VIRTUAL_SURROUND,
                config_id::GESTURE_REMAP,
                config_id::GESTURE_NOISE_CYCLE,
                config_id::AUTO_ANSWER_PHONE,
                config_id::VOICE_DETECTION,
                config_id::DUAL_CONNECTION,
                config_id::DUAL_SYNC_STATUS,
                config_id::LOW_LATENCY,
                config_id::SMART_DENOISE,
                config_id::AUTO_NOISE,
                config_id::ADAPTIVE_SENSE,
                config_id::PERSONALIZED_ANC,
                config_id::COMMUTING_IMMERSE,
                config_id::SCENE_RENDERING,
                config_id::NOTIFICATION_SOUND,
                config_id::NOTIFICATION_VOLUME,
                config_id::ADAPTIVE_VOLUME,
                config_id::ENHANCED_SOUND,
                config_id::FIRMWARE_VERSIONS,
                config_id::SERIAL_NUMBER,
            ];
            for id in probe_ids {
                if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                    abort_stale_session(ctx, s).await;
                    return;
                }
                if cloud_device.as_ref().and_then(|d| d.allows_config(id)) == Some(false) {
                    continue;
                }
                let read_res = s.read_configs(&[id]).await;
                drain_session_events(
                    generation,
                    &mut ctx.active_find_target,
                    &mut ctx.evt_rx,
                    on_msg,
                );
                emit_read_result(id, generation, read_res, false, on_msg);
            }
            if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                abort_stale_session(ctx, s).await;
                return;
            }
            if !s.is_config_verified(config_id::SPATIAL_AUDIO_CONFIG)
                && cloud_device
                    .as_ref()
                    .and_then(|d| d.allows_config(config_id::SPATIAL_AUDIO))
                    != Some(false)
            {
                let read_res = s.read_configs(&[config_id::SPATIAL_AUDIO]).await;
                drain_session_events(
                    generation,
                    &mut ctx.active_find_target,
                    &mut ctx.evt_rx,
                    on_msg,
                );
                emit_read_result(
                    config_id::SPATIAL_AUDIO,
                    generation,
                    read_res,
                    false,
                    on_msg,
                );
            }
            if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                abort_stale_session(ctx, s).await;
                return;
            }
            drain_session_events(
                generation,
                &mut ctx.active_find_target,
                &mut ctx.evt_rx,
                on_msg,
            );
            on_msg(AppMessage::InitialProbeCompleted { generation });
            ctx.connected_container_id = device.container_id;
            ctx.session = Some(s);
        }
        Err(err) => {
            if is_unreachable_connect_error(&err) {
                tracing::debug!(%err, "earbuds unreachable during connect; treating as disconnected");
                on_msg(AppMessage::ConnectUnreachable { generation });
            } else {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: err.to_string(),
                });
            }
        }
    }
}

fn is_unreachable_connect_error(err: &TransportError) -> bool {
    matches!(
        err,
        TransportError::ControlServiceNotFound(_)
            | TransportError::AllTransportsFailed { .. }
            | TransportError::GattStatus(_)
            | TransportError::Timeout(_)
            | TransportError::Closed
    )
}

fn format_write_error(action: &str, wear_hint: &str, err: &TransportError) -> String {
    match err {
        TransportError::RcspStatus { .. } => format!("Couldn't {action} — {wear_hint} ({err})"),
        _ => format!("Couldn't {action} ({err})"),
    }
}

fn format_config_write_error(config_id: u16, err: &TransportError) -> String {
    match config_id {
        config_id::LOW_LATENCY => format_write_error(
            "update Low latency",
            "end any active call or HFP audio session first",
            err,
        ),
        config_id::GESTURE_REMAP => format_write_error(
            "update gesture",
            "make sure both earphones are connected and out of the case",
            err,
        ),
        config_id::GESTURE_NOISE_CYCLE => format_write_error(
            "update noise control cycle",
            "select at least two modes with both earphones connected",
            err,
        ),
        _ => format!("Couldn't apply setting ({err})"),
    }
}

#[allow(clippy::too_many_lines)]
async fn handle_command<F: Fn(AppMessage)>(cmd: WorkerCommand, ctx: &mut WorkerCtx, on_msg: &F) {
    let r#gen = ctx.generation;
    match cmd {
        WorkerCommand::RefreshDevices => {
            match tokio::task::spawn_blocking(|| {
                let known_ids: Vec<String> =
                    crate::cloud::load_device_cache().into_keys().collect();
                list_paired_devices_scan(&known_ids)
            })
            .await
            {
                Ok(Ok(scan)) => on_msg(AppMessage::DevicesLoaded(scan)),
                Ok(Err(err)) => on_msg(AppMessage::RefreshDevicesFailed(err.to_string())),
                Err(err) => on_msg(AppMessage::RefreshDevicesFailed(err.to_string())),
            }
        }
        WorkerCommand::Connect { device, generation } => {
            if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                tracing::debug!(generation, "skipping superseded Connect command");
                return;
            }
            connect_and_probe(&device, generation, ctx, on_msg).await;
        }
        WorkerCommand::SetNoiseMode(mode) => {
            if let Some(s) = ctx.session.as_mut() {
                let write_failed = if let Err(err) = s.set_noise_mode(mode).await {
                    let hint = if mode == NoiseMode::Anc {
                        "put in both earphones and try again"
                    } else {
                        "put in your earphones and try again"
                    };
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format_write_error("switch noise mode", hint, &err),
                    });
                    true
                } else {
                    false
                };
                read_and_emit_after_write(s, r#gen, config_id::NOISE_LEVEL, write_failed, on_msg)
                    .await;
                if s.is_config_verified(config_id::COMMUTING_IMMERSE) {
                    read_and_emit_after_write(
                        s,
                        r#gen,
                        config_id::COMMUTING_IMMERSE,
                        write_failed,
                        on_msg,
                    )
                    .await;
                }
            }
        }
        WorkerCommand::SetNoiseLevel { mode, level } => {
            if let Some(s) = ctx.session.as_mut() {
                let write_failed = if let Err(err) = s.set_noise_level(mode, level).await {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format_write_error(
                            "apply noise level",
                            "put in both earphones and try again",
                            &err,
                        ),
                    });
                    true
                } else {
                    false
                };
                read_and_emit_after_write(s, r#gen, config_id::NOISE_LEVEL, write_failed, on_msg)
                    .await;
            }
        }
        WorkerCommand::SetLegacyAutoNoise {
            enabled,
            off_level,
            clear_peer,
        } => {
            if let Some(s) = ctx.session.as_mut() {
                let peer_cleared = match clear_peer {
                    Some(PeerClear::Config(peer_id)) => {
                        s.write_verified_config(peer_id, vec![0]).await.is_ok()
                    }
                    Some(PeerClear::LegacyAutoNoise { .. }) | None => false,
                };
                let level = if enabled { 3 } else { off_level };
                let write_res = s.set_noise_level(NoiseMode::Anc, level).await;
                let read_res = s.read_configs(&[config_id::NOISE_LEVEL]).await;
                let silently_rejected = write_res.is_ok()
                    && enabled
                    && read_res.as_ref().is_ok_and(|tlvs| {
                        tlvs.iter().any(|tlv| {
                            tlv.config_id == config_id::NOISE_LEVEL
                                && parse_noise_level(&tlv.value).is_some_and(|(m, l)| {
                                    m != NoiseMode::Anc || l.is_some_and(|lvl| lvl != 3)
                                })
                        })
                    });
                let failed = write_res.is_err() || silently_rejected;
                if failed
                    && peer_cleared
                    && let Some(PeerClear::Config(peer_id)) = clear_peer
                {
                    let _ = s.write_verified_config(peer_id, vec![1]).await;
                }
                if let Err(err) = write_res {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format_write_error(
                            "update Adaptive noise cancellation",
                            "put in both earphones and try again",
                            &err,
                        ),
                    });
                } else if silently_rejected {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: "Couldn't enable Adaptive noise cancellation — put in both earphones and try again."
                            .to_string(),
                    });
                }
                if let Some(PeerClear::Config(peer_id)) = clear_peer {
                    read_and_emit_after_write(s, r#gen, peer_id, failed, on_msg).await;
                }
                emit_read_result(config_id::NOISE_LEVEL, r#gen, read_res, failed, on_msg);
            }
        }
        WorkerCommand::SetWearDetection(enabled) => {
            if let Some(s) = ctx.session.as_mut() {
                let write_failed = if let Err(err) = s.set_wear_detection(enabled).await {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format!("Couldn't update In-ear detection ({err})"),
                    });
                    true
                } else {
                    false
                };
                if !read_run_info_and_emit(s, r#gen, on_msg).await && write_failed {
                    on_msg(AppMessage::RunInfoLoaded {
                        generation: r#gen,
                        wear_detection: Some(!enabled),
                        anc_mode: None,
                        edr_address: None,
                        ble_address: None,
                    });
                }
            }
        }
        WorkerCommand::WriteConfig {
            config_id,
            value,
            clear_peer,
        } => {
            if let Some(s) = ctx.session.as_mut() {
                let peer_cleared = match clear_peer {
                    Some(PeerClear::Config(peer_id)) => {
                        s.write_verified_config(peer_id, vec![0]).await.is_ok()
                    }
                    Some(PeerClear::LegacyAutoNoise { off_level }) => {
                        s.set_noise_level(NoiseMode::Anc, off_level).await.is_ok()
                    }
                    None => false,
                };
                let write_res = s.write_verified_config(config_id, value.clone()).await;
                let read_res = s.read_configs(&[config_id]).await;
                let silently_rejected = write_res.is_ok()
                    && value.as_slice() == [1]
                    && read_res.as_ref().is_ok_and(|tlvs| {
                        tlvs.iter()
                            .any(|tlv| tlv.config_id == config_id && tlv.value.as_slice() == [0])
                    });
                if (write_res.is_err() || silently_rejected) && peer_cleared {
                    match clear_peer {
                        Some(PeerClear::Config(peer_id)) => {
                            let _ = s.write_verified_config(peer_id, vec![1]).await;
                        }
                        Some(PeerClear::LegacyAutoNoise { .. }) => {
                            let _ = s.set_noise_level(NoiseMode::Anc, 3).await;
                        }
                        None => {}
                    }
                }
                let failed = write_res.is_err() || silently_rejected;
                if let Err(err) = write_res {
                    let message = format_config_write_error(config_id, &err);
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message,
                    });
                } else if silently_rejected {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: "Couldn't apply setting — check that both earphones are worn and try again."
                            .to_string(),
                    });
                }
                match clear_peer {
                    Some(PeerClear::Config(peer_id)) => {
                        read_and_emit_after_write(s, r#gen, peer_id, failed, on_msg).await;
                    }
                    Some(PeerClear::LegacyAutoNoise { .. }) => {
                        read_and_emit_after_write(s, r#gen, config_id::NOISE_LEVEL, failed, on_msg)
                            .await;
                    }
                    None => {}
                }
                emit_read_result(config_id, r#gen, read_res, failed, on_msg);
            }
        }
        WorkerCommand::SetVoiceDetection(mode) => {
            if let Some(s) = ctx.session.as_mut() {
                let write_failed = if let Err(err) = s
                    .write_verified_config(config_id::VOICE_DETECTION, mode.to_wire().to_vec())
                    .await
                {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format!("Couldn't update Voice detection ({err})"),
                    });
                    true
                } else {
                    false
                };
                read_and_emit_after_write(
                    s,
                    r#gen,
                    config_id::VOICE_DETECTION,
                    write_failed,
                    on_msg,
                )
                .await;
            }
        }
        WorkerCommand::SetNotificationVolume(vol) => {
            if let Some(s) = ctx.session.as_mut() {
                let write_failed = if let Err(err) = s
                    .write_verified_config(config_id::NOTIFICATION_VOLUME, vec![vol])
                    .await
                {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format!("Couldn't update Notification sound volume ({err})"),
                    });
                    true
                } else {
                    false
                };
                read_and_emit_after_write(
                    s,
                    r#gen,
                    config_id::NOTIFICATION_VOLUME,
                    write_failed,
                    on_msg,
                )
                .await;
            }
        }
        WorkerCommand::SetFindDevice(target) => apply_find_device(target, ctx, on_msg).await,
        WorkerCommand::SetCommuteMode(_)
        | WorkerCommand::SetEqPreset(_)
        | WorkerCommand::PreviewCustomEq(_)
        | WorkerCommand::SaveCustomEq(_)
        | WorkerCommand::ResetCustomEq
        | WorkerCommand::SetSpatial { .. }
        | WorkerCommand::SetVirtualSurround(_)
        | WorkerCommand::SetSpatialAudioMode(_)
        | WorkerCommand::SetScene(_)
        | WorkerCommand::RenameDevice { .. } => {
            if let Some(s) = ctx.session.as_mut() {
                handle_audio_command(cmd, s, r#gen, on_msg).await;
            } else if let WorkerCommand::RenameDevice { previous_name, .. } = cmd {
                on_msg(AppMessage::DeviceRenameFailed {
                    generation: r#gen,
                    previous_name,
                    reason: "Earphones disconnected before rename could be saved".to_string(),
                });
            }
        }
        WorkerCommand::SyncCatalog
        | WorkerCommand::ClearCache
        | WorkerCommand::FetchDeviceImage { .. }
        | WorkerCommand::StartFitTest { .. }
        | WorkerCommand::CancelFitTest
        | WorkerCommand::Disconnect { .. }
        | WorkerCommand::Shutdown => {}
    }
}

async fn handle_preview_eq<F: Fn(AppMessage)>(
    bands: Vec<EqBand>,
    ctx: &mut WorkerCtx,
    on_msg: &F,
) -> bool {
    let Some(s) = ctx.session.as_mut() else {
        return false;
    };
    let generation = ctx.generation;
    match encode_preview_custom_eq_value(&bands) {
        Ok(payload) => {
            if let Err(err) = s.write_verified_config(config_id::CUSTOM_EQ, payload).await {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: format_write_error(
                        "update custom EQ",
                        "put in both earphones and try again",
                        &err,
                    ),
                });
                read_and_emit_after_write(s, generation, config_id::CUSTOM_EQ, true, on_msg).await;
                return false;
            }
            true
        }
        Err(err) => {
            on_msg(AppMessage::ErrorOccurred {
                generation,
                message: err.to_string(),
            });
            read_and_emit_after_write(s, generation, config_id::CUSTOM_EQ, true, on_msg).await;
            false
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn handle_audio_command<F: Fn(AppMessage)>(
    cmd: WorkerCommand,
    s: &mut BudsSession,
    generation: u64,
    on_msg: &F,
) {
    match cmd {
        WorkerCommand::SetCommuteMode(mode) => {
            let write_failed = if let Err(err) = s
                .write_verified_config(config_id::COMMUTING_IMMERSE, vec![mode as u8])
                .await
            {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: format_write_error(
                        "switch commute mode",
                        "put in both earphones and try again",
                        &err,
                    ),
                });
                true
            } else {
                false
            };
            read_and_emit_after_write(
                s,
                generation,
                config_id::COMMUTING_IMMERSE,
                write_failed,
                on_msg,
            )
            .await;
            read_and_emit(s, generation, config_id::NOISE_LEVEL, on_msg).await;
        }
        WorkerCommand::SetEqPreset(preset) => apply_eq_preset(s, generation, preset, on_msg).await,
        WorkerCommand::SaveCustomEq(bands) => match encode_set_custom_eq_value(&bands) {
            Ok(payload) => {
                let write_failed = if let Err(err) =
                    s.write_verified_config(config_id::CUSTOM_EQ, payload).await
                {
                    on_msg(AppMessage::ErrorOccurred {
                        generation,
                        message: format_write_error(
                            "save custom EQ",
                            "put in both earphones and try again",
                            &err,
                        ),
                    });
                    true
                } else {
                    false
                };
                read_and_emit_after_write(
                    s,
                    generation,
                    config_id::CUSTOM_EQ,
                    write_failed,
                    on_msg,
                )
                .await;
                read_and_emit(s, generation, config_id::EQ_PRESET, on_msg).await;
            }
            Err(err) => {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: err.to_string(),
                });
                read_and_emit_after_write(s, generation, config_id::CUSTOM_EQ, true, on_msg).await;
            }
        },
        WorkerCommand::ResetCustomEq => {
            let write_failed = if let Err(err) = s
                .write_verified_config(config_id::CUSTOM_EQ, RESET_CUSTOM_EQ_VALUE.to_vec())
                .await
            {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: format_write_error(
                        "reset custom EQ",
                        "put in both earphones and try again",
                        &err,
                    ),
                });
                true
            } else {
                false
            };
            read_and_emit_after_write(s, generation, config_id::CUSTOM_EQ, write_failed, on_msg)
                .await;
            read_and_emit(s, generation, config_id::EQ_PRESET, on_msg).await;
        }
        WorkerCommand::SetSpatial {
            config,
            scene,
            check_96k_block,
        } => {
            apply_spatial_config(s, generation, config, scene, check_96k_block, on_msg).await;
        }
        WorkerCommand::SetVirtualSurround(enabled) => {
            // APK `DeviceConfigVirtualSurround` (`0x24`) is independent of `0x1D`/`0x1E` bit 4.
            let write_res = s
                .write_verified_config(config_id::VIRTUAL_SURROUND, vec![u8::from(enabled)])
                .await;
            let mut actual_vs: Option<bool> = None;
            if let Ok(tlvs) = s.read_configs(&[config_id::VIRTUAL_SURROUND]).await {
                for tlv in tlvs {
                    if tlv.value.is_empty() {
                        continue;
                    }
                    if tlv.config_id == config_id::VIRTUAL_SURROUND {
                        actual_vs = Some(tlv.value[0] != 0);
                    }
                    on_msg(AppMessage::ConfigUpdated {
                        generation,
                        config_id: tlv.config_id,
                        value: tlv.value,
                    });
                }
            }
            if let Err(err) = write_res {
                if actual_vs.is_none() {
                    on_msg(AppMessage::ConfigRevert {
                        generation,
                        config_id: config_id::VIRTUAL_SURROUND,
                    });
                }
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: format_write_error(
                        "update Immersive sound",
                        "turn off LDAC on your active audio source",
                        &err,
                    ),
                });
            } else if enabled && actual_vs == Some(false) {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: "Immersive sound couldn't be enabled (turn off LDAC or end any active call and try again).".to_string(),
                });
            }
        }
        WorkerCommand::SetSpatialAudioMode(mode) => {
            let write_failed = if let Err(err) = s
                .write_verified_config(config_id::DOLBY_AUDIO_SPATIAL_MODE, vec![mode as u8])
                .await
            {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: format!("Couldn't switch Audio mode ({err})"),
                });
                true
            } else {
                false
            };
            read_and_emit_after_write(
                s,
                generation,
                config_id::DOLBY_AUDIO_SPATIAL_MODE,
                write_failed,
                on_msg,
            )
            .await;
            if s.is_config_verified(config_id::SPATIAL_AUDIO_CONFIG) {
                read_and_emit(s, generation, config_id::SPATIAL_AUDIO_CONFIG, on_msg).await;
            }
            if s.is_config_verified(config_id::SCENE_RENDERING) {
                read_and_emit(s, generation, config_id::SCENE_RENDERING, on_msg).await;
            }
        }
        WorkerCommand::SetScene(scene) => {
            let write_failed = if let Err(err) = s
                .write_verified_config(config_id::SCENE_RENDERING, encode_scene_value(scene))
                .await
            {
                on_msg(AppMessage::ErrorOccurred {
                    generation,
                    message: format_write_error(
                        "update Scene rendering",
                        "turn on Dimensional audio first",
                        &err,
                    ),
                });
                true
            } else {
                false
            };
            read_and_emit_after_write(
                s,
                generation,
                config_id::SCENE_RENDERING,
                write_failed,
                on_msg,
            )
            .await;
        }
        WorkerCommand::RenameDevice {
            name,
            previous_name,
        } => match s.set_device_name(&name).await {
            Ok(()) => {
                on_msg(AppMessage::DeviceRenamed { generation, name });
            }
            Err(err) => {
                on_msg(AppMessage::DeviceRenameFailed {
                    generation,
                    previous_name,
                    reason: format_write_error(
                        "rename earphones",
                        "make sure both earphones are connected and out of the case",
                        &err,
                    ),
                });
            }
        },
        _ => {}
    }
}

#[allow(clippy::too_many_lines)]
async fn apply_spatial_config<F: Fn(AppMessage)>(
    s: &mut BudsSession,
    generation: u64,
    cfg: SpatialConfig,
    desired_scene: SpatialSceneSync,
    check_96k_block: bool,
    on_msg: &F,
) {
    // Refresh 0x004A (BLUETOOTH_INFO) before enabling Dimensional audio on 96 kHz-restricted models.
    if check_96k_block
        && cfg.spatial_enabled()
        && s.is_config_verified(config_id::BLUETOOTH_INFO)
        && let Ok(tlvs) = s.read_configs(&[config_id::BLUETOOTH_INFO]).await
    {
        let mut blocked = false;
        for tlv in tlvs {
            if tlv.value.is_empty() {
                continue;
            }
            if tlv.config_id == config_id::BLUETOOTH_INFO
                && parse_bluetooth_info_96k_blocked(&tlv.value)
            {
                blocked = true;
            }
            on_msg(AppMessage::ConfigUpdated {
                generation,
                config_id: tlv.config_id,
                value: tlv.value,
            });
        }
        if blocked {
            let read_id = if s.is_config_verified(config_id::SPATIAL_AUDIO_CONFIG) {
                config_id::SPATIAL_AUDIO_CONFIG
            } else {
                config_id::SPATIAL_AUDIO
            };
            read_and_emit_after_write(s, generation, read_id, true, on_msg).await;

            on_msg(AppMessage::ErrorOccurred {
                generation,
                message: "Dimensional audio isn't supported by this encoding format".to_string(),
            });
            return;
        }
    }

    let write_res = s
        .write_verified_config(config_id::SPATIAL_AUDIO, vec![cfg.raw])
        .await;

    // Read back whichever spatial config ID the earbuds expose (0x001E or 0x001D) so the UI
    // reflects the true state and detects silent firmware rejections (e.g., 96 kHz LDAC).
    let read_ids: &[u16] = if s.is_config_verified(config_id::SPATIAL_AUDIO_CONFIG) {
        &[config_id::SPATIAL_AUDIO_CONFIG, config_id::SPATIAL_AUDIO]
    } else {
        &[config_id::SPATIAL_AUDIO, config_id::SPATIAL_AUDIO_CONFIG]
    };
    let mut actual_spatial: Option<SpatialConfig> = None;
    for &read_id in read_ids {
        if let Ok(tlvs) = s.read_configs(&[read_id]).await {
            for tlv in tlvs {
                if tlv.value.is_empty() {
                    continue;
                }
                if tlv.config_id == config_id::SPATIAL_AUDIO_CONFIG
                    || tlv.config_id == config_id::SPATIAL_AUDIO
                {
                    actual_spatial = Some(SpatialConfig::from_raw(tlv.value[0]));
                }
                on_msg(AppMessage::ConfigUpdated {
                    generation,
                    config_id: tlv.config_id,
                    value: tlv.value,
                });
            }
        }
        if actual_spatial.is_some() {
            break;
        }
    }
    if write_res.is_err() && actual_spatial.is_none() {
        on_msg(AppMessage::ConfigRevert {
            generation,
            config_id: read_ids[0],
        });
    }

    // Keep 0x0036 (Scene rendering) in sync with Spatial audio: on multi-scene buds like
    // Redmi Buds 8 Pro (P76), 0x1D alone with 0x36=[00] can leave spatial DSP inactive.
    let spatial_silently_rejected =
        actual_spatial.is_some_and(|actual| actual.spatial_enabled() != cfg.spatial_enabled());
    let mut scene_write_err: Option<TransportError> = None;
    if write_res.is_ok() && s.is_config_verified(config_id::SCENE_RENDERING) {
        let payload = match desired_scene {
            SpatialSceneSync::Activate(scene)
                if actual_spatial.is_none_or(SpatialConfig::spatial_enabled) =>
            {
                Some(encode_scene_activate(scene))
            }
            SpatialSceneSync::Clear
                if actual_spatial.is_none_or(|actual| !actual.spatial_enabled()) =>
            {
                Some(encode_scene_value(None))
            }
            SpatialSceneSync::Unchanged
            | SpatialSceneSync::Activate(_)
            | SpatialSceneSync::Clear => None,
        };
        if let Some(bytes) = payload
            && let Err(err) = s
                .write_verified_config(config_id::SCENE_RENDERING, bytes)
                .await
        {
            scene_write_err = Some(err);
        }
    }
    if s.is_config_verified(config_id::SCENE_RENDERING) {
        read_and_emit_after_write(
            s,
            generation,
            config_id::SCENE_RENDERING,
            write_res.is_err() || scene_write_err.is_some() || spatial_silently_rejected,
            on_msg,
        )
        .await;
    }

    if let Err(err) = write_res {
        // `0xF2` error carries `customizedCode` in `response_params()`, where `params[2] == 2`
        // indicates 96 kHz / LDAC encoding rejection and `params[2] == 1` indicates a generic failure.
        let message = match &err {
            TransportError::RcspStatus { params, .. } if params.get(2) == Some(&2) => {
                "Dimensional audio isn't supported by this encoding format".to_string()
            }
            TransportError::RcspStatus { params, .. } if params.get(2) == Some(&1) => {
                "Couldn't apply setting".to_string()
            }
            TransportError::RcspStatus { .. } if cfg.spatial_enabled() => format_write_error(
                "enable Dimensional audio",
                "switch LDAC to 48 kHz (or off) and make sure earphones aren't in a call",
                &err,
            ),
            _ => format_write_error(
                "update Dimensional audio",
                "check that earphones are worn and not in a call",
                &err,
            ),
        };
        on_msg(AppMessage::ErrorOccurred {
            generation,
            message,
        });
    } else if let Some(actual) = actual_spatial
        && cfg.spatial_enabled()
        && !actual.spatial_enabled()
    {
        on_msg(AppMessage::ErrorOccurred {
            generation,
            message: "Dimensional audio isn't supported by this encoding format".to_string(),
        });
    } else if let Some(err) = scene_write_err {
        on_msg(AppMessage::ErrorOccurred {
            generation,
            message: format_write_error(
                "update Scene rendering",
                "turn on Dimensional audio first",
                &err,
            ),
        });
    }
}

async fn apply_find_device<F: Fn(AppMessage)>(
    target: Option<FindTarget>,
    ctx: &mut WorkerCtx,
    on_msg: &F,
) {
    let generation = ctx.generation;
    if let Some(s) = ctx.session.as_mut() {
        // Stop any currently ringing target before switching to a different target.
        if let (Some(prev), Some(next)) = (ctx.active_find_target, target)
            && prev != next
            && s.set_find_device(false, prev).await.is_ok()
        {
            ctx.active_find_target = None;
            on_msg(AppMessage::ConfigUpdated {
                generation,
                config_id: config_id::FIND_DEVICE,
                value: vec![0, prev as u8],
            });
        }
        let (ringing, t) = match target {
            Some(t) => (true, t),
            None => (false, ctx.active_find_target.unwrap_or(FindTarget::Both)),
        };
        let write_failed = match s.set_find_device(ringing, t).await {
            Ok(()) => {
                ctx.active_find_target = target;
                false
            }
            Err(err) => {
                on_msg(AppMessage::FindDeviceFailed {
                    generation,
                    was_stopping: !ringing,
                    reason: err.to_string(),
                });
                true
            }
        };
        read_and_emit_after_write(s, generation, config_id::FIND_DEVICE, write_failed, on_msg)
            .await;
    }
}

async fn apply_eq_preset<F: Fn(AppMessage)>(
    s: &mut BudsSession,
    generation: u64,
    preset: EqPreset,
    on_msg: &F,
) {
    let write_res =
        if preset == EqPreset::Personalized && s.is_config_verified(config_id::CUSTOM_EQ) {
            let res = s
                .write_verified_config(
                    config_id::CUSTOM_EQ,
                    encode_select_custom_eq_mode(preset as u8),
                )
                .await;
            if res.is_err() {
                s.write_verified_config(config_id::EQ_PRESET, vec![preset as u8])
                    .await
            } else {
                Ok(())
            }
        } else {
            s.write_verified_config(config_id::EQ_PRESET, vec![preset as u8])
                .await
        };
    let write_failed = write_res.is_err();
    if let Err(err) = write_res {
        on_msg(AppMessage::ErrorOccurred {
            generation,
            message: format_write_error(
                "switch sound profile",
                "put in both earphones and try again",
                &err,
            ),
        });
    }
    read_and_emit_after_write(s, generation, config_id::EQ_PRESET, write_failed, on_msg).await;
    if preset == EqPreset::Personalized && s.is_config_verified(config_id::CUSTOM_EQ) {
        read_and_emit(s, generation, config_id::CUSTOM_EQ, on_msg).await;
    }
}

async fn start_fit_test<F: Fn(AppMessage)>(
    kind: FitTestKind,
    fit_gen: u64,
    ctx: &mut WorkerCtx,
    fit_audio_fallback: &mut DebounceSlot<()>,
    fit_timeout: &mut DebounceSlot<()>,
    on_msg: &F,
) {
    audio::stop_playback();
    ctx.active_fit_test = None;
    fit_audio_fallback.clear();
    fit_timeout.clear();

    let Some(s) = ctx.session.as_mut() else {
        on_msg(AppMessage::FitTestFinished {
            generation: ctx.generation,
            fit_gen,
            result: None,
            message: Some("Connect your earphones before running the fit test.".into()),
        });
        return;
    };

    // For ear-canal fit tests (3013), verify both earphones are worn via 0x000C before starting.
    if kind == FitTestKind::EarCanal
        && let Ok(tlvs) = s.read_configs(&[config_id::WEAR_STATUS]).await
        && let Some(wear) = tlvs
            .iter()
            .find(|t| t.config_id == config_id::WEAR_STATUS)
            .and_then(|t| parse_wear_status(&t.value))
        && !wear.both_worn()
    {
        on_msg(AppMessage::FitTestFinished {
            generation: ctx.generation,
            fit_gen,
            result: None,
            message: Some("Place earphones in both ears before starting the test".into()),
        });
        return;
    }

    if let Err(err) = s.set_ear_fit_test(kind, true).await {
        let message = match &err {
            TransportError::RcspStatus { status: 9, .. } => {
                "Place earphones in both ears before starting the test".into()
            }
            TransportError::RcspStatus { status: 10, .. } => {
                "End your current call before starting the test.".into()
            }
            _ => format_write_error(
                "start ear tip fit test",
                "make sure both earphones are in your ears",
                &err,
            ),
        };
        on_msg(AppMessage::FitTestFinished {
            generation: ctx.generation,
            fit_gen,
            result: None,
            message: Some(message),
        });
        return;
    }

    ctx.active_fit_test = Some(ActiveFitTest {
        kind,
        fit_gen,
        audio_started: false,
    });
    // Wait for firmware `0xF4` code 3 (`ReadyStartAudio`) before playing `fitness_detect.wav`,
    // with a short fallback timer if a firmware variant omits code 3.
    fit_audio_fallback.schedule(());
    fit_timeout.schedule(());
}

async fn handle_fit_notify<F: Fn(AppMessage)>(
    evt: FitTestEvent,
    ctx: &mut WorkerCtx,
    fit_audio_fallback: &mut DebounceSlot<()>,
    fit_timeout: &mut DebounceSlot<()>,
    on_msg: &F,
) {
    let Some(active) = ctx.active_fit_test.as_mut() else {
        return;
    };
    let kind = active.kind;

    match evt {
        FitTestEvent::ReadyStartAudio => {
            fit_audio_fallback.clear();
            if !active.audio_started {
                let container_id = ctx.connected_container_id;
                let token = audio::reserve_playback_token();
                tokio::task::spawn_blocking(move || {
                    if let Err(err_code) = audio::play_fit_test_cue(container_id, token) {
                        tracing::warn!(err_code, "fit test audio cue failed while starting");
                    }
                });
                active.audio_started = true;
            }
        }
        FitTestEvent::NotInEars => {
            finish_fit_test(
                ctx,
                fit_audio_fallback,
                fit_timeout,
                false,
                None,
                Some("Place earphones in both ears before starting the test".into()),
                on_msg,
            )
            .await;
        }
        FitTestEvent::InCall => {
            finish_fit_test(
                ctx,
                fit_audio_fallback,
                fit_timeout,
                false,
                None,
                Some("End your current call before starting the test.".into()),
                on_msg,
            )
            .await;
        }
        FitTestEvent::Result { left, right } => {
            audio::stop_playback();
            // For ear-canal fit tests (3013), enable Personalized ANC (0x003B) when both pass.
            if kind == FitTestKind::EarCanal
                && left == FitQuality::Good
                && right == FitQuality::Good
                && let Some(s) = ctx.session.as_mut()
            {
                if s.is_config_verified(config_id::FIT_CAPABILITY) {
                    read_and_emit(s, ctx.generation, config_id::FIT_CAPABILITY, on_msg).await;
                }
                if s.is_config_verified(config_id::PERSONALIZED_ANC) {
                    let _ = s
                        .write_verified_config(config_id::PERSONALIZED_ANC, vec![0x01])
                        .await;
                    read_and_emit(s, ctx.generation, config_id::PERSONALIZED_ANC, on_msg).await;
                }
            }
            finish_fit_test(
                ctx,
                fit_audio_fallback,
                fit_timeout,
                false,
                Some((left, right)),
                None,
                on_msg,
            )
            .await;
        }
        FitTestEvent::Pending => {}
    }
}

async fn finish_fit_test<F: Fn(AppMessage)>(
    ctx: &mut WorkerCtx,
    fit_audio_fallback: &mut DebounceSlot<()>,
    fit_timeout: &mut DebounceSlot<()>,
    send_stop: bool,
    result: Option<(FitQuality, FitQuality)>,
    message: Option<String>,
    on_msg: &F,
) {
    audio::stop_playback();
    let prev = ctx.active_fit_test.take();
    fit_audio_fallback.clear();
    fit_timeout.clear();

    if send_stop
        && let Some(active) = prev
        && let Some(s) = ctx.session.as_mut()
    {
        let _ = s.set_ear_fit_test(active.kind, false).await;
    }

    if let Some(active) = prev {
        on_msg(AppMessage::FitTestFinished {
            generation: ctx.generation,
            fit_gen: active.fit_gen,
            result,
            message,
        });
    }
}

#[cfg(windows)]
struct ThemeWatcher {
    settings: windows::UI::ViewManagement::UISettings,
    token: i64,
}

#[cfg(windows)]
impl Drop for ThemeWatcher {
    fn drop(&mut self) {
        let _ = self.settings.RemoveColorValuesChanged(self.token);
    }
}

#[cfg(windows)]
fn is_light_background(settings: &windows::UI::ViewManagement::UISettings) -> Option<bool> {
    use windows::UI::ViewManagement::UIColorType;
    let bg = settings.GetColorValue(UIColorType::Background).ok()?;
    Some((5 * u32::from(bg.G) + 2 * u32::from(bg.R) + u32::from(bg.B)) > (8 * 128))
}

#[cfg(windows)]
pub(crate) fn detect_is_light_theme() -> bool {
    windows::UI::ViewManagement::UISettings::new()
        .ok()
        .and_then(|settings| is_light_background(&settings))
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub(crate) fn detect_is_light_theme() -> bool {
    false
}

#[cfg(windows)]
fn start_theme_watcher<F>(on_msg: std::sync::Arc<F>) -> Option<ThemeWatcher>
where
    F: Fn(AppMessage) + Send + Sync + 'static,
{
    use windows::Foundation::TypedEventHandler;
    use windows::UI::ViewManagement::UISettings;
    use windows_core::{IInspectable, Ref};

    let settings = match UISettings::new() {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(%err, "failed to create WinRT UISettings for theme watcher");
            return None;
        }
    };
    if let Some(is_light) = is_light_background(&settings) {
        on_msg(AppMessage::ThemeChanged(is_light));
    }
    let handler = TypedEventHandler::<UISettings, IInspectable>::new(
        move |sender: Ref<'_, UISettings>, _| {
            if let Some(s) = sender.as_ref()
                && let Some(is_light) = is_light_background(s)
            {
                on_msg(AppMessage::ThemeChanged(is_light));
            }
            Ok(())
        },
    );
    let token = match settings.ColorValuesChanged(&handler) {
        Ok(tok) => tok,
        Err(err) => {
            tracing::warn!(%err, "failed to subscribe to UISettings::ColorValuesChanged");
            return None;
        }
    };
    Some(ThemeWatcher { settings, token })
}

#[cfg(not(windows))]
fn start_theme_watcher<F>(_on_msg: std::sync::Arc<F>) -> Option<()>
where
    F: Fn(AppMessage) + Send + Sync + 'static,
{
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use buds_transport::TransportError;

    #[test]
    fn error_classifiers_and_formatters() {
        assert!(is_unreachable_connect_error(&TransportError::Timeout(1000)));
        assert!(is_unreachable_connect_error(&TransportError::GattStatus(
            "Unreachable".into()
        )));
        assert!(!is_unreachable_connect_error(&TransportError::Protocol(
            buds_protocol::ProtocolError::InvalidMagic
        )));

        assert!(
            format_write_error("Low latency", "", &TransportError::Timeout(1000))
                .contains("Low latency")
        );
        assert!(
            format_config_write_error(
                config_id::LOW_LATENCY,
                &TransportError::RcspStatus {
                    status: 1,
                    params: Vec::new(),
                }
            )
            .contains("end any active call")
        );
    }

    #[tokio::test]
    async fn debounce_slot_schedule_clear_and_take() {
        let mut slot: DebounceSlot<u8> = DebounceSlot::new(Duration::from_millis(20));
        assert!(slot.take().is_none());
        slot.schedule(1);
        slot.schedule(2);
        slot.wait().await;
        assert_eq!(slot.take(), Some(2));
        assert!(slot.take().is_none());

        slot.schedule(3);
        slot.clear();
        assert!(slot.take().is_none());
    }

    #[test]
    fn emit_read_result_ignores_empty_tlvs_and_reverts_on_miss() {
        let msgs = std::sync::Mutex::new(Vec::new());
        emit_read_result(
            config_id::LOW_LATENCY,
            7,
            Ok(vec![buds_protocol::tlv::DeviceConfigTlv::new(
                config_id::LOW_LATENCY,
                Vec::new(),
            )]),
            true,
            &|m| msgs.lock().unwrap().push(m),
        );
        let collected = msgs.into_inner().unwrap();
        assert_eq!(collected.len(), 1);
        assert!(matches!(
            collected[0],
            AppMessage::ConfigRevert {
                generation: 7,
                config_id: config_id::LOW_LATENCY,
            }
        ));
    }

    #[test]
    fn sync_active_find_clears_target_on_unsolicited_stop() {
        let mut active = Some(FindTarget::Left);
        sync_active_find_from_event(
            &mut active,
            &SessionEvent::ConfigNotified {
                config_id: config_id::FIND_DEVICE,
                value: vec![0x00, 0x01],
            },
        );
        assert_eq!(active, None);
    }
}
