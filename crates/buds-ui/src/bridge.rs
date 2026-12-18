//! Background Tokio MTA runtime bridge between `buds-transport`
//! and the `WinUI` 3 STA UI thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buds_protocol::commands::config_id;
use buds_transport::ble_adv::PassiveAdvertWatcher;
use buds_transport::ble_gatt::list_paired_devices;
use buds_transport::session::BudsSession;
use buds_transport::{PairedDevice, SessionEvent, TransportError};
use tokio::sync::mpsc;

use crate::state::AppMessage;

/// Commands sent from the `WinUI` 3 UI thread to the background Bluetooth runtime.
#[derive(Debug, Clone)]
pub enum WorkerCommand {
    RefreshDevices,
    Connect {
        device: PairedDevice,
        generation: u64,
    },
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

    loop {
        tokio::select! {
            Some(evt) = ctx.evt_rx.recv() => {
                dispatch_session_event(ctx.generation, evt, &*on_msg);
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    WorkerCommand::Shutdown => {
                        if let Some(s) = ctx.session.take() {
                            s.close_quiet().await;
                        }
                        break;
                    }
                    other => {
                        handle_command(other, &mut ctx, &*on_msg).await;
                    }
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
        SessionEvent::NoiseModeUpdated(_) => {}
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

            let probe_ids = [config_id::FIRMWARE_VERSIONS, config_id::SERIAL_NUMBER];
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

async fn handle_command<F: Fn(AppMessage)>(cmd: WorkerCommand, ctx: &mut WorkerCtx, on_msg: &F) {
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
        WorkerCommand::Shutdown => {}
    }
}
