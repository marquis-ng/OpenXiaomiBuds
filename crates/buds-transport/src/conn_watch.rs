//! Zero-polling Windows OS Bluetooth connection-state watcher.
//!
//! Uses `Windows.Devices.Enumeration.DeviceWatcher` over `AssociationEndpoint` metadata
//! (`System.Devices.Aep.IsConnected`) for paired Classic BR/EDR and BLE devices.
//!
//! Crucially, this watcher **never** opens a `BluetoothDevice`, `BluetoothLEDevice`,
//! `GattSession`, or `StreamSocket` handle, so it holds zero Bluetooth / `MiWear` control
//! locks while disconnected.

use tokio::sync::mpsc;

use crate::TransportError;

/// Event emitted when Windows reports a paired Bluetooth endpoint changing OS connection state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsConnectionEvent {
    pub device_id: String,
    pub mac_address: Option<u64>,
    pub connected: bool,
}

/// Active OS Bluetooth connection-state watcher (stops automatically on drop).
pub struct ConnectionWatcher {
    #[cfg(windows)]
    _inner: win_impl::WinConnectionWatcher,
}

impl std::fmt::Debug for ConnectionWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionWatcher").finish_non_exhaustive()
    }
}

impl ConnectionWatcher {
    /// Starts watching paired Classic Bluetooth and BLE endpoints for OS `IsConnected`
    /// `false -> true` transitions.
    #[cfg(not(windows))]
    pub fn start() -> Result<(Self, mpsc::UnboundedReceiver<OsConnectionEvent>), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn start() -> Result<(Self, mpsc::UnboundedReceiver<OsConnectionEvent>), TransportError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let inner = win_impl::WinConnectionWatcher::start(tx)?;
        Ok((Self { _inner: inner }, rx))
    }
}

#[cfg(windows)]
mod win_impl {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, mpsc as std_mpsc};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use tokio::sync::mpsc;
    use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
    use windows::Devices::Enumeration::{
        DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DeviceWatcher,
    };
    use windows::Foundation::{IPropertyValue, TypedEventHandler};
    use windows_collections::IIterable;
    use windows_core::{HSTRING, IInspectable, Interface, Ref};

    use super::OsConnectionEvent;
    use crate::{TransportError, parse_mac_from_device_id};

    const PROP_IS_CONNECTED: &str = "System.Devices.Aep.IsConnected";
    const INITIAL_RESTART_BACKOFF: Duration = Duration::from_secs(2);
    const MAX_RESTART_BACKOFF: Duration = Duration::from_secs(30);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum WatcherSlot {
        Classic,
        Ble,
    }

    enum CtrlMsg {
        Stopped(WatcherSlot),
        Shutdown,
    }

    #[derive(Default)]
    struct WatchState {
        known_connected: HashMap<String, bool>,
        initial_done: bool,
    }

    struct WatchedDevice {
        watcher: DeviceWatcher,
        added_token: Option<i64>,
        updated_token: Option<i64>,
        removed_token: Option<i64>,
        enum_token: Option<i64>,
        stopped_token: Option<i64>,
    }

    impl WatchedDevice {
        fn stop_and_cleanup(&self) {
            if let Some(tok) = self.added_token {
                let _ = self.watcher.RemoveAdded(tok);
            }
            if let Some(tok) = self.updated_token {
                let _ = self.watcher.RemoveUpdated(tok);
            }
            if let Some(tok) = self.removed_token {
                let _ = self.watcher.RemoveRemoved(tok);
            }
            if let Some(tok) = self.enum_token {
                let _ = self.watcher.RemoveEnumerationCompleted(tok);
            }
            if let Some(tok) = self.stopped_token {
                let _ = self.watcher.RemoveStopped(tok);
            }
            let _ = self.watcher.Stop();
        }
    }

    impl Drop for WatchedDevice {
        fn drop(&mut self) {
            self.stop_and_cleanup();
        }
    }

    pub struct WinConnectionWatcher {
        ctrl_tx: std_mpsc::Sender<CtrlMsg>,
        thread: Option<JoinHandle<()>>,
    }

    impl WinConnectionWatcher {
        #[allow(clippy::too_many_lines)]
        pub fn start(tx: mpsc::UnboundedSender<OsConnectionEvent>) -> Result<Self, TransportError> {
            let (ctrl_tx, ctrl_rx) = std_mpsc::channel::<CtrlMsg>();
            let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), TransportError>>(1);
            let ctrl_tx_thread = ctrl_tx.clone();

            let thread = std::thread::Builder::new()
                .name("buds-conn-watch".into())
                .spawn(move || {
                    let _ = windows_core::init_mta();
                    let mut classic = start_slot(WatcherSlot::Classic, &tx, &ctrl_tx_thread).ok();
                    let mut ble = start_slot(WatcherSlot::Ble, &tx, &ctrl_tx_thread).ok();

                    if classic.is_none() && ble.is_none() {
                        let _ = init_tx.send(Err(TransportError::Platform(
                            "failed to start Bluetooth OS connection watchers".to_string(),
                        )));
                        return;
                    }
                    let _ = init_tx.send(Ok(()));

                    let mut classic_backoff = INITIAL_RESTART_BACKOFF;
                    let mut ble_backoff = INITIAL_RESTART_BACKOFF;
                    let mut pending_classic_restart = classic.is_none();
                    let mut pending_ble_restart = ble.is_none();

                    loop {
                        let wait = if pending_classic_restart || pending_ble_restart {
                            let mut d = MAX_RESTART_BACKOFF;
                            if pending_classic_restart {
                                d = d.min(classic_backoff);
                            }
                            if pending_ble_restart {
                                d = d.min(ble_backoff);
                            }
                            Some(d)
                        } else {
                            None
                        };

                        let msg = match wait {
                            Some(delay) => match ctrl_rx.recv_timeout(delay) {
                                Ok(m) => Some(m),
                                Err(std_mpsc::RecvTimeoutError::Timeout) => None,
                                Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                            },
                            None => match ctrl_rx.recv() {
                                Ok(m) => Some(m),
                                Err(_) => break,
                            },
                        };

                        match msg {
                            Some(CtrlMsg::Shutdown) => break,
                            Some(CtrlMsg::Stopped(WatcherSlot::Classic)) => {
                                tracing::info!(
                                    "Classic Bluetooth DeviceWatcher stopped; scheduling restart"
                                );
                                classic = None;
                                pending_classic_restart = true;
                            }
                            Some(CtrlMsg::Stopped(WatcherSlot::Ble)) => {
                                tracing::info!(
                                    "BLE DeviceWatcher stopped; scheduling restart"
                                );
                                ble = None;
                                pending_ble_restart = true;
                            }
                            None => {
                                if pending_classic_restart {
                                    match start_slot(WatcherSlot::Classic, &tx, &ctrl_tx_thread) {
                                        Ok(w) => {
                                            classic = Some(w);
                                            pending_classic_restart = false;
                                            classic_backoff = INITIAL_RESTART_BACKOFF;
                                            tracing::info!(
                                                "Classic Bluetooth DeviceWatcher restarted"
                                            );
                                        }
                                        Err(err) => {
                                            tracing::debug!(
                                                %err,
                                                "Classic Bluetooth DeviceWatcher restart failed; retrying"
                                            );
                                            classic_backoff =
                                                (classic_backoff * 2).min(MAX_RESTART_BACKOFF);
                                        }
                                    }
                                }
                                if pending_ble_restart {
                                    match start_slot(WatcherSlot::Ble, &tx, &ctrl_tx_thread) {
                                        Ok(w) => {
                                            ble = Some(w);
                                            pending_ble_restart = false;
                                            ble_backoff = INITIAL_RESTART_BACKOFF;
                                            tracing::info!("BLE DeviceWatcher restarted");
                                        }
                                        Err(err) => {
                                            tracing::debug!(
                                                %err,
                                                "BLE DeviceWatcher restart failed; retrying"
                                            );
                                            ble_backoff =
                                                (ble_backoff * 2).min(MAX_RESTART_BACKOFF);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    drop(classic);
                    drop(ble);
                })
                .map_err(|e| TransportError::Platform(format!("conn_watch thread failed: {e}")))?;

            match init_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Self {
                    ctrl_tx,
                    thread: Some(thread),
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    let _ = ctrl_tx.send(CtrlMsg::Shutdown);
                    tracing::warn!("connection watcher timed out during startup; detaching thread");
                    Err(TransportError::Platform(
                        "connection watcher timed out during startup".to_string(),
                    ))
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = thread.join();
                    Err(TransportError::Platform(
                        "connection watcher thread exited during startup".to_string(),
                    ))
                }
            }
        }
    }

    impl Drop for WinConnectionWatcher {
        fn drop(&mut self) {
            let _ = self.ctrl_tx.send(CtrlMsg::Shutdown);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn start_slot(
        slot: WatcherSlot,
        tx: &mpsc::UnboundedSender<OsConnectionEvent>,
        ctrl_tx: &std_mpsc::Sender<CtrlMsg>,
    ) -> Result<WatchedDevice, TransportError> {
        let selector = match slot {
            WatcherSlot::Classic => BluetoothDevice::GetDeviceSelectorFromPairingState(true)
                .map_err(|e| TransportError::Platform(format!("Classic selector failed: {e}")))?,
            WatcherSlot::Ble => BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
                .map_err(|e| TransportError::Platform(format!("BLE selector failed: {e}")))?,
        };
        start_one_watcher(&selector, slot, tx, ctrl_tx)
    }

    #[allow(clippy::too_many_lines)]
    fn start_one_watcher(
        selector: &HSTRING,
        slot: WatcherSlot,
        tx: &mpsc::UnboundedSender<OsConnectionEvent>,
        ctrl_tx: &std_mpsc::Sender<CtrlMsg>,
    ) -> Result<WatchedDevice, TransportError> {
        let props: IIterable<HSTRING> = vec![HSTRING::from(PROP_IS_CONNECTED)].into();
        let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
            selector,
            &props,
            DeviceInformationKind::AssociationEndpoint,
        )
        .map_err(|e| TransportError::Platform(format!("CreateWatcher failed: {e}")))?;

        let state = Arc::new(Mutex::new(WatchState::default()));

        // Added: seed known state; if a device appears already connected after initial scan, notify.
        let added_token = {
            let state = Arc::clone(&state);
            let tx = tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, info: Ref<'_, DeviceInformation>| {
                    let Some(info) = info.as_ref() else {
                        return Ok(());
                    };
                    let Ok(id) = info.Id().map(|s| s.to_string_lossy()) else {
                        return Ok(());
                    };
                    let is_conn = info
                        .Properties()
                        .ok()
                        .and_then(|p| read_bool_prop(&p, PROP_IS_CONNECTED))
                        .unwrap_or(false);
                    if let Ok(mut guard) = state.lock() {
                        let prev = guard.known_connected.insert(id.clone(), is_conn);
                        if guard.initial_done && is_conn && prev != Some(true) {
                            let mac_address = parse_mac_from_device_id(&id);
                            let _ = tx.send(OsConnectionEvent {
                                device_id: id,
                                mac_address,
                                connected: true,
                            });
                        }
                    }
                    Ok(())
                },
            );
            watcher.Added(&handler).ok()
        };

        // Updated: fire on a real false -> true transition (even before EnumerationCompleted)
        // or an unknown -> true transition once initial enumeration completes.
        let updated_token = {
            let state = Arc::clone(&state);
            let tx = tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, update: Ref<'_, DeviceInformationUpdate>| {
                    let Some(update) = update.as_ref() else {
                        return Ok(());
                    };
                    let Ok(id) = update.Id().map(|s| s.to_string_lossy()) else {
                        return Ok(());
                    };
                    let Some(is_conn) = update
                        .Properties()
                        .ok()
                        .and_then(|p| read_bool_prop(&p, PROP_IS_CONNECTED))
                    else {
                        return Ok(());
                    };
                    if let Ok(mut guard) = state.lock() {
                        let prev = guard.known_connected.insert(id.clone(), is_conn);
                        let connected_live = is_conn
                            && (prev == Some(false) || (guard.initial_done && prev != Some(true)));
                        let disconnected_live = !is_conn && prev == Some(true);
                        if connected_live || disconnected_live {
                            let mac_address = parse_mac_from_device_id(&id);
                            let _ = tx.send(OsConnectionEvent {
                                device_id: id,
                                mac_address,
                                connected: is_conn,
                            });
                        }
                    }
                    Ok(())
                },
            );
            watcher.Updated(&handler).ok()
        };

        // Removed: forget cached state and notify disconnect if previously connected.
        let removed_token = {
            let state = Arc::clone(&state);
            let tx = tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, update: Ref<'_, DeviceInformationUpdate>| {
                    let Some(update) = update.as_ref() else {
                        return Ok(());
                    };
                    if let Ok(id) = update.Id().map(|s| s.to_string_lossy())
                        && let Ok(mut guard) = state.lock()
                        && guard.known_connected.remove(&id) == Some(true)
                    {
                        let mac_address = parse_mac_from_device_id(&id);
                        let _ = tx.send(OsConnectionEvent {
                            device_id: id,
                            mac_address,
                            connected: false,
                        });
                    }
                    Ok(())
                },
            );
            watcher.Removed(&handler).ok()
        };

        // EnumerationCompleted: start emitting live connect transitions.
        let enum_token = {
            let state = Arc::clone(&state);
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, _args: Ref<'_, IInspectable>| {
                    if let Ok(mut guard) = state.lock() {
                        guard.initial_done = true;
                    }
                    Ok(())
                },
            );
            watcher.EnumerationCompleted(&handler).ok()
        };

        // Stopped: signal the control loop to tear down and restart with backoff after
        // sleep/wake, Airplane Mode, or Bluetooth radio toggles.
        let stopped_token = {
            let ctrl_tx = ctrl_tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, _args: Ref<'_, IInspectable>| {
                    let _ = ctrl_tx.send(CtrlMsg::Stopped(slot));
                    Ok(())
                },
            );
            watcher.Stopped(&handler).ok()
        };

        let entry = WatchedDevice {
            watcher,
            added_token,
            updated_token,
            removed_token,
            enum_token,
            stopped_token,
        };

        entry
            .watcher
            .Start()
            .map_err(|e| TransportError::Platform(format!("DeviceWatcher::Start failed: {e}")))?;

        Ok(entry)
    }

    fn read_bool_prop(
        props: &windows_collections::IMapView<HSTRING, IInspectable>,
        key: &str,
    ) -> Option<bool> {
        let val = props.Lookup(&HSTRING::from(key)).ok()?;
        let pv: IPropertyValue = val.cast().ok()?;
        pv.GetBoolean().ok()
    }
}
