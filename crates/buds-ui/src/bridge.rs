//! Background Tokio MTA runtime bridge between `buds-transport`
//! and the `WinUI` 3 STA UI thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buds_protocol::commands::config_id;
use buds_protocol::models::{CommuteMode, NoiseMode};
use buds_transport::ble_adv::PassiveAdvertWatcher;
use buds_transport::ble_gatt::list_paired_devices;
use buds_transport::session::BudsSession;
use buds_transport::{PairedDevice, SessionEvent, TransportError};
use tokio::sync::mpsc;

use crate::state::AppMessage;

const NOISE_SLIDER_DEBOUNCE: Duration = Duration::from_millis(200);

/// Commands sent from the `WinUI` 3 UI thread to the background Bluetooth runtime.
#[derive(Debug, Clone)]
pub enum WorkerCommand {
    RefreshDevices,
    Connect {
        device: PairedDevice,
        generation: u64,
    },
    SetNoiseMode(NoiseMode),
    SetNoiseLevel {
        mode: NoiseMode,
        level: u8,
    },
    WriteConfig {
        config_id: u16,
        value: Vec<u8>,
    },
    SetCommuteMode(CommuteMode),
    Shutdown,
}

/// Handle to the dedicated background Tokio + `WinRT` MTA worker thread.
#[derive(Debug)]
pub struct BluetoothBridge {
    cmd_tx: mpsc::UnboundedSender<WorkerCommand>,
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
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<WorkerCommand>();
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

    pub fn send(&self, cmd: WorkerCommand) {
        if let WorkerCommand::Connect { generation, .. } = &cmd {
            self.latest_connect_gen
                .fetch_max(*generation, Ordering::SeqCst);
        }
        let _ = self.cmd_tx.send(cmd);
    }
}

impl Drop for BluetoothBridge {
    fn drop(&mut self) {
        // Signal the worker to close Bluetooth handles quietly,
        // waiting briefly (bounded) so shutdown flushes without risking a UI-thread hang.
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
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

struct WorkerCtx {
    session: Option<BudsSession>,
    generation: u64,
    latest_connect_gen: Arc<AtomicU64>,
    evt_tx: mpsc::UnboundedSender<SessionEvent>,
    evt_rx: mpsc::UnboundedReceiver<SessionEvent>,
}

async fn run_worker_loop<F>(
    cmd_rx: &mut mpsc::UnboundedReceiver<WorkerCommand>,
    latest_connect_gen: Arc<AtomicU64>,
    on_msg: std::sync::Arc<F>,
) where
    F: Fn(AppMessage) + Send + Sync + 'static,
{
    let (evt_tx, evt_rx) = mpsc::unbounded_channel::<SessionEvent>();
    let mut ctx = WorkerCtx {
        session: None,
        generation: 0,
        latest_connect_gen,
        evt_tx,
        evt_rx,
    };
    let mut pending_noise: DebounceSlot<(NoiseMode, u8)> = DebounceSlot::new(NOISE_SLIDER_DEBOUNCE);

    loop {
        tokio::select! {
            Some(evt) = ctx.evt_rx.recv() => {
                let sync_noise = matches!(evt, SessionEvent::NoiseModeUpdated(_));
                let sync_commute = sync_noise
                    || matches!(evt, SessionEvent::ConfigNotified { config_id: config_id::NOISE_LEVEL, .. });
                if sync_commute {
                    pending_noise.clear();
                }
                dispatch_session_event(ctx.generation, evt, &*on_msg);
                if let Some(s) = ctx.session.as_mut() {
                    if sync_noise {
                        read_and_emit(s, ctx.generation, config_id::NOISE_LEVEL, &*on_msg).await;
                    }
                    if sync_commute && s.is_config_verified(config_id::COMMUTING_IMMERSE) {
                        read_and_emit(s, ctx.generation, config_id::COMMUTING_IMMERSE, &*on_msg).await;
                    }
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    WorkerCommand::Shutdown => {
                        if let Some(s) = ctx.session.take() {
                            s.close_quiet().await;
                        }
                        break;
                    }
                    WorkerCommand::SetNoiseLevel { mode, level } => {
                        pending_noise.schedule((mode, level));
                    }
                    other => {
                        match &other {
                            WorkerCommand::Connect { .. }
                            | WorkerCommand::SetNoiseMode(_)
                            | WorkerCommand::SetCommuteMode(_) => {
                                pending_noise.clear();
                            }
                            _ => {}
                        }
                        handle_command(other, &mut ctx, &*on_msg).await;
                    }
                }
            }
            () = pending_noise.wait() => {
                if let Some((mode, level)) = pending_noise.take() {
                    handle_command(
                        WorkerCommand::SetNoiseLevel { mode, level },
                        &mut ctx,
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
                    ctx.session = None;
                    pending_noise.clear();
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
            on_msg(AppMessage::ConfigUpdated {
                generation,
                config_id,
                value,
            });
        }
    }
}

/// Synchronously drains all buffered `SessionEvent`s so lifecycle events (such as
/// `SessionConnected` and `SessionDisconnected`) are always delivered strictly in order
/// before subsequent `ConfigUpdated` / `RunInfoLoaded` messages.
fn drain_session_events<F: Fn(AppMessage)>(
    generation: u64,
    evt_rx: &mut mpsc::UnboundedReceiver<SessionEvent>,
    on_msg: &F,
) {
    while let Ok(evt) = evt_rx.try_recv() {
        dispatch_session_event(generation, evt, on_msg);
    }
}

async fn read_and_emit<F: Fn(AppMessage)>(
    session: &mut BudsSession,
    generation: u64,
    id: u16,
    on_msg: &F,
) {
    match session.read_configs(&[id]).await {
        Ok(tlvs) => {
            for tlv in tlvs {
                on_msg(AppMessage::ConfigUpdated {
                    generation,
                    config_id: tlv.config_id,
                    value: tlv.value,
                });
            }
        }
        Err(err) => {
            tracing::debug!(config_id = format_args!("0x{id:04X}"), %err, "config read skipped");
        }
    }
}

async fn read_run_info_and_emit<F: Fn(AppMessage)>(
    session: &mut BudsSession,
    generation: u64,
    on_msg: &F,
) {
    match session.read_run_info().await {
        Ok(run_info) => {
            on_msg(AppMessage::RunInfoLoaded {
                generation,
                anc_mode: run_info.anc_status.and_then(NoiseMode::from_u8),
                edr_address: run_info.edr_address,
                ble_address: run_info.ble_address,
            });
        }
        Err(err) => tracing::debug!(%err, "run info read failed"),
    }
}

async fn connect_and_probe<F: Fn(AppMessage)>(
    device: &PairedDevice,
    generation: u64,
    ctx: &mut WorkerCtx,
    on_msg: &F,
) {
    let prev_gen = ctx.generation;
    ctx.generation = generation;
    if let Some(prev) = ctx.session.take() {
        prev.close_quiet().await;
        drain_session_events(prev_gen, &mut ctx.evt_rx, on_msg);
    }
    match BudsSession::connect_device(device, ctx.evt_tx.clone()).await {
        Ok((mut s, _info)) => {
            if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                s.close_quiet().await;
                return;
            }
            drain_session_events(generation, &mut ctx.evt_rx, on_msg);
            read_run_info_and_emit(&mut s, generation, on_msg).await;

            // Sync host Unix clock (0x0028, DeviceConfigTime) on connect.
            if let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH)
                && let Ok(unix_secs) = u32::try_from(elapsed.as_secs())
            {
                let _ = s.sync_device_time(unix_secs).await;
            }

            let probe_ids = [
                config_id::NOISE_LEVEL,
                config_id::WEAR_STATUS,
                config_id::SMART_DENOISE,
                config_id::AUTO_NOISE,
                config_id::ADAPTIVE_SENSE,
                config_id::PERSONALIZED_ANC,
                config_id::COMMUTING_IMMERSE,
                config_id::FIRMWARE_VERSIONS,
                config_id::SERIAL_NUMBER,
            ];
            for id in probe_ids {
                if ctx.latest_connect_gen.load(Ordering::SeqCst) > generation {
                    s.close_quiet().await;
                    return;
                }
                read_and_emit(&mut s, generation, id, on_msg).await;
            }
            on_msg(AppMessage::InitialProbeCompleted { generation });
            drain_session_events(generation, &mut ctx.evt_rx, on_msg);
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

async fn handle_command<F: Fn(AppMessage)>(cmd: WorkerCommand, ctx: &mut WorkerCtx, on_msg: &F) {
    let r#gen = ctx.generation;
    match cmd {
        WorkerCommand::RefreshDevices => {
            match tokio::task::spawn_blocking(|| list_paired_devices(&[])).await {
                Ok(Ok(list)) => on_msg(AppMessage::DevicesLoaded(list)),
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
                if let Err(err) = s.set_noise_mode(mode).await {
                    let hint = if mode == NoiseMode::Anc {
                        "put in both earphones and try again"
                    } else {
                        "put in your earphones and try again"
                    };
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format_write_error("switch noise mode", hint, &err),
                    });
                }
                read_and_emit(s, r#gen, config_id::NOISE_LEVEL, on_msg).await;
                if s.is_config_verified(config_id::COMMUTING_IMMERSE) {
                    read_and_emit(s, r#gen, config_id::COMMUTING_IMMERSE, on_msg).await;
                }
            }
        }
        WorkerCommand::SetNoiseLevel { mode, level } => {
            if let Some(s) = ctx.session.as_mut() {
                if let Err(err) = s.set_noise_level(mode, level).await {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format_write_error(
                            "apply noise level",
                            "put in both earphones and try again",
                            &err,
                        ),
                    });
                }
                read_and_emit(s, r#gen, config_id::NOISE_LEVEL, on_msg).await;
            }
        }
        WorkerCommand::WriteConfig { config_id, value } => {
            if let Some(s) = ctx.session.as_mut() {
                if let Err(err) = s.write_verified_config(config_id, value).await {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format!("Couldn't apply setting ({err})"),
                    });
                }
                read_and_emit(s, r#gen, config_id, on_msg).await;
            }
        }
        WorkerCommand::SetCommuteMode(mode) => {
            if let Some(s) = ctx.session.as_mut() {
                if let Err(err) = s
                    .write_verified_config(config_id::COMMUTING_IMMERSE, vec![mode as u8])
                    .await
                {
                    on_msg(AppMessage::ErrorOccurred {
                        generation: r#gen,
                        message: format_write_error(
                            "switch commute mode",
                            "put in both earphones and try again",
                            &err,
                        ),
                    });
                }
                read_and_emit(s, r#gen, config_id::COMMUTING_IMMERSE, on_msg).await;
                read_and_emit(s, r#gen, config_id::NOISE_LEVEL, on_msg).await;
            }
        }
        WorkerCommand::Shutdown => {}
    }
}
