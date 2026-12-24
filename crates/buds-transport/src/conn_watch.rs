//! Zero-polling Windows OS Bluetooth connection-state watcher.
//!
//! Uses `Windows.Devices.Enumeration.DeviceWatcher` over `AssociationEndpoint` metadata
//! (`System.Devices.Aep.IsConnected`) for paired Classic BR/EDR and BLE devices.
//!
//! Crucially, this watcher **never** opens a `BluetoothDevice`, `BluetoothLEDevice`,
//! `GattSession`, or `StreamSocket` handle, so it holds zero Bluetooth / `MiWear` control
//! locks while disconnected.

use tokio::sync::mpsc;

use crate::{TransportError, TransportKind};

/// Event emitted when Windows reports a paired Bluetooth endpoint changing OS connection state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsConnectionEvent {
    pub device_id: String,
    pub mac_address: Option<u64>,
    pub transport: TransportKind,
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
    /// connect and disconnect transitions.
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
    use std::collections::{HashMap, HashSet};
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
    use crate::TransportKind;
    use crate::{TransportError, parse_mac_from_device_id};

    const PROP_IS_CONNECTED: &str = "System.Devices.Aep.IsConnected";
    const INITIAL_RESTART_BACKOFF: Duration = Duration::from_secs(2);
    const MAX_RESTART_BACKOFF: Duration = Duration::from_secs(30);
    const HEALTHY_UPTIME: Duration = Duration::from_secs(5);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum WatcherSlot {
        Classic,
        Ble,
    }

    enum CtrlMsg {
        Stopped(WatcherSlot, u64),
        Shutdown,
    }

    #[derive(Default)]
    struct WatchState {
        known_connected: HashMap<String, bool>,
        prev_connected_before_restart: HashSet<String>,
        initial_done: bool,
    }

    impl WatchState {
        fn snapshot_connected(&self) -> HashSet<String> {
            let mut ids: HashSet<String> = self
                .known_connected
                .iter()
                .filter(|&(_, &connected)| connected)
                .map(|(id, _)| id.clone())
                .collect();
            ids.extend(self.prev_connected_before_restart.iter().cloned());
            ids
        }
    }

    struct WatchedDevice {
        id: u64,
        watcher: DeviceWatcher,
        state: Arc<Mutex<WatchState>>,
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
                    let mut next_id: u64 = 1;
                    let mut alloc_id = || {
                        let id = next_id;
                        next_id = next_id.wrapping_add(1).max(1);
                        id
                    };
                    let mut classic = start_slot(
                        WatcherSlot::Classic,
                        alloc_id(),
                        &tx,
                        &ctrl_tx_thread,
                        false,
                        HashSet::new(),
                    )
                    .ok();
                    let mut ble = start_slot(
                        WatcherSlot::Ble,
                        alloc_id(),
                        &tx,
                        &ctrl_tx_thread,
                        false,
                        HashSet::new(),
                    )
                    .ok();
                    let mut classic_prev_connected: HashSet<String> = HashSet::new();
                    let mut ble_prev_connected: HashSet<String> = HashSet::new();

                    if classic.is_none() && ble.is_none() {
                        let _ = init_tx.send(Err(TransportError::Platform(
                            "failed to start Bluetooth OS connection watchers".to_string(),
                        )));
                        return;
                    }
                    let _ = init_tx.send(Ok(()));

                    let mut classic_backoff = INITIAL_RESTART_BACKOFF;
                    let mut ble_backoff = INITIAL_RESTART_BACKOFF;
                    let mut classic_started_at = classic.is_some().then(std::time::Instant::now);
                    let mut ble_started_at = ble.is_some().then(std::time::Instant::now);
                    let mut classic_retry_at = classic
                        .is_none()
                        .then(|| std::time::Instant::now() + classic_backoff);
                    let mut ble_retry_at = ble
                        .is_none()
                        .then(|| std::time::Instant::now() + ble_backoff);

                    loop {
                        let next_deadline = match (classic_retry_at, ble_retry_at) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (Some(a), None) => Some(a),
                            (None, Some(b)) => Some(b),
                            (None, None) => None,
                        };

                        let msg = match next_deadline {
                            Some(deadline) => {
                                let delay = deadline.saturating_duration_since(std::time::Instant::now());
                                match ctrl_rx.recv_timeout(delay) {
                                    Ok(m) => Some(m),
                                    Err(std_mpsc::RecvTimeoutError::Timeout) => None,
                                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                            None => match ctrl_rx.recv() {
                                Ok(m) => Some(m),
                                Err(_) => break,
                            },
                        };

                        match msg {
                            Some(CtrlMsg::Shutdown) => break,
                            Some(CtrlMsg::Stopped(WatcherSlot::Classic, id)) => {
                                if classic.as_ref().is_none_or(|w| w.id != id) {
                                    continue;
                                }
                                tracing::info!(
                                    "Classic Bluetooth DeviceWatcher stopped; scheduling restart"
                                );
                                if let Some(prev) = classic.take()
                                    && let Ok(guard) = prev.state.lock()
                                {
                                    classic_prev_connected = guard.snapshot_connected();
                                }
                                if classic_started_at
                                    .take()
                                    .is_some_and(|t| t.elapsed() >= HEALTHY_UPTIME)
                                {
                                    classic_backoff = INITIAL_RESTART_BACKOFF;
                                } else {
                                    classic_backoff =
                                        (classic_backoff * 2).min(MAX_RESTART_BACKOFF);
                                }
                                classic_retry_at = Some(std::time::Instant::now() + classic_backoff);
                            }
                            Some(CtrlMsg::Stopped(WatcherSlot::Ble, id)) => {
                                if ble.as_ref().is_none_or(|w| w.id != id) {
                                    continue;
                                }
                                tracing::info!(
                                    "BLE DeviceWatcher stopped; scheduling restart"
                                );
                                if let Some(prev) = ble.take()
                                    && let Ok(guard) = prev.state.lock()
                                {
                                    ble_prev_connected = guard.snapshot_connected();
                                }
                                if ble_started_at
                                    .take()
                                    .is_some_and(|t| t.elapsed() >= HEALTHY_UPTIME)
                                {
                                    ble_backoff = INITIAL_RESTART_BACKOFF;
                                } else {
                                    ble_backoff = (ble_backoff * 2).min(MAX_RESTART_BACKOFF);
                                }
                                ble_retry_at = Some(std::time::Instant::now() + ble_backoff);
                            }
                            None => {
                                let now = std::time::Instant::now();
                                if classic_retry_at.is_some_and(|t| now >= t) {
                                    match start_slot(
                                        WatcherSlot::Classic,
                                        alloc_id(),
                                        &tx,
                                        &ctrl_tx_thread,
                                        true,
                                        classic_prev_connected.clone(),
                                    ) {
                                        Ok(w) => {
                                            classic_prev_connected.clear();
                                            classic = Some(w);
                                            classic_started_at = Some(std::time::Instant::now());
                                            classic_retry_at = None;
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
                                            classic_retry_at =
                                                Some(std::time::Instant::now() + classic_backoff);
                                        }
                                    }
                                }
                                if ble_retry_at.is_some_and(|t| now >= t) {
                                    match start_slot(
                                        WatcherSlot::Ble,
                                        alloc_id(),
                                        &tx,
                                        &ctrl_tx_thread,
                                        true,
                                        ble_prev_connected.clone(),
                                    ) {
                                        Ok(w) => {
                                            ble_prev_connected.clear();
                                            ble = Some(w);
                                            ble_started_at = Some(std::time::Instant::now());
                                            ble_retry_at = None;
                                            tracing::info!("BLE DeviceWatcher restarted");
                                        }
                                        Err(err) => {
                                            tracing::debug!(
                                                %err,
                                                "BLE DeviceWatcher restart failed; retrying"
                                            );
                                            ble_backoff =
                                                (ble_backoff * 2).min(MAX_RESTART_BACKOFF);
                                            ble_retry_at =
                                                Some(std::time::Instant::now() + ble_backoff);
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
        id: u64,
        tx: &mpsc::UnboundedSender<OsConnectionEvent>,
        ctrl_tx: &std_mpsc::Sender<CtrlMsg>,
        emit_initial_connected: bool,
        prev_connected: HashSet<String>,
    ) -> Result<WatchedDevice, TransportError> {
        let selector = match slot {
            WatcherSlot::Classic => BluetoothDevice::GetDeviceSelectorFromPairingState(true)
                .map_err(|e| TransportError::Platform(format!("Classic selector failed: {e}")))?,
            WatcherSlot::Ble => BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
                .map_err(|e| TransportError::Platform(format!("BLE selector failed: {e}")))?,
        };
        start_one_watcher(
            &selector,
            slot,
            id,
            tx,
            ctrl_tx,
            emit_initial_connected,
            prev_connected,
        )
    }

    #[allow(clippy::too_many_lines)]
    fn start_one_watcher(
        selector: &HSTRING,
        slot: WatcherSlot,
        id: u64,
        tx: &mpsc::UnboundedSender<OsConnectionEvent>,
        ctrl_tx: &std_mpsc::Sender<CtrlMsg>,
        emit_initial_connected: bool,
        prev_connected: HashSet<String>,
    ) -> Result<WatchedDevice, TransportError> {
        let transport = match slot {
            WatcherSlot::Ble => TransportKind::BleGatt,
            WatcherSlot::Classic => TransportKind::SppRfcomm,
        };
        let props: IIterable<HSTRING> = vec![HSTRING::from(PROP_IS_CONNECTED)].into();
        let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
            selector,
            &props,
            DeviceInformationKind::AssociationEndpoint,
        )
        .map_err(|e| TransportError::Platform(format!("CreateWatcher failed: {e}")))?;

        let state = Arc::new(Mutex::new(WatchState {
            known_connected: HashMap::new(),
            prev_connected_before_restart: prev_connected,
            initial_done: false,
        }));

        // Added: seed known state; notify if connected after initial scan or on post-restart enumeration
        // (e.g. after Sleep/Wake or Bluetooth radio toggle).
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
                        let was_connected_before_restart =
                            guard.prev_connected_before_restart.remove(&id);
                        let prev = guard.known_connected.insert(id.clone(), is_conn);
                        if (guard.initial_done || emit_initial_connected)
                            && is_conn
                            && prev != Some(true)
                        {
                            let mac_address = parse_mac_from_device_id(&id);
                            let _ = tx.send(OsConnectionEvent {
                                device_id: id,
                                mac_address,
                                transport,
                                connected: true,
                            });
                        } else if !is_conn && was_connected_before_restart {
                            let mac_address = parse_mac_from_device_id(&id);
                            let _ = tx.send(OsConnectionEvent {
                                device_id: id,
                                mac_address,
                                transport,
                                connected: false,
                            });
                        }
                    }
                    Ok(())
                },
            );
            Some(
                watcher
                    .Added(&handler)
                    .map_err(|e| TransportError::Platform(e.to_string()))?,
            )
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
                                transport,
                                connected: is_conn,
                            });
                        }
                    }
                    Ok(())
                },
            );
            match watcher.Updated(&handler) {
                Ok(tok) => Some(tok),
                Err(e) => {
                    if let Some(tok) = added_token {
                        let _ = watcher.RemoveAdded(tok);
                    }
                    return Err(TransportError::Platform(e.to_string()));
                }
            }
        };

        let mut entry = WatchedDevice {
            id,
            watcher,
            state: Arc::clone(&state),
            added_token,
            updated_token,
            removed_token: None,
            enum_token: None,
            stopped_token: None,
        };

        // Removed: forget cached state and notify disconnect if previously connected.
        {
            let state = Arc::clone(&state);
            let tx = tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, update: Ref<'_, DeviceInformationUpdate>| {
                    let Some(update) = update.as_ref() else {
                        return Ok(());
                    };
                    if let Ok(id) = update.Id().map(|s| s.to_string_lossy())
                        && let Ok(mut guard) = state.lock()
                    {
                        let was_prev = guard.prev_connected_before_restart.remove(&id);
                        if guard.known_connected.remove(&id) == Some(true) || was_prev {
                            let mac_address = parse_mac_from_device_id(&id);
                            let _ = tx.send(OsConnectionEvent {
                                device_id: id,
                                mac_address,
                                transport,
                                connected: false,
                            });
                        }
                    }
                    Ok(())
                },
            );
            entry.removed_token = Some(entry.watcher.Removed(&handler).map_err(|e| {
                TransportError::Platform(format!("DeviceWatcher::Removed failed: {e}"))
            })?);
        }

        // EnumerationCompleted: reconcile any endpoints that disappeared while stopped,
        // then start emitting live connect transitions.
        {
            let state = Arc::clone(&state);
            let tx = tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, _args: Ref<'_, IInspectable>| {
                    if let Ok(mut guard) = state.lock() {
                        guard.initial_done = true;
                        for id in guard.prev_connected_before_restart.drain() {
                            let mac_address = parse_mac_from_device_id(&id);
                            let _ = tx.send(OsConnectionEvent {
                                device_id: id,
                                mac_address,
                                transport,
                                connected: false,
                            });
                        }
                    }
                    Ok(())
                },
            );
            entry.enum_token = Some(entry.watcher.EnumerationCompleted(&handler).map_err(|e| {
                TransportError::Platform(format!("DeviceWatcher::EnumerationCompleted failed: {e}"))
            })?);
        }

        // Stopped: signal the control loop to tear down and restart with backoff after
        // sleep/wake, Airplane Mode, or Bluetooth radio toggles.
        {
            let ctrl_tx = ctrl_tx.clone();
            let handler = TypedEventHandler::new(
                move |_w: Ref<'_, DeviceWatcher>, _args: Ref<'_, IInspectable>| {
                    let _ = ctrl_tx.send(CtrlMsg::Stopped(slot, id));
                    Ok(())
                },
            );
            entry.stopped_token = Some(entry.watcher.Stopped(&handler).map_err(|e| {
                TransportError::Platform(format!("DeviceWatcher::Stopped failed: {e}"))
            })?);
        }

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
