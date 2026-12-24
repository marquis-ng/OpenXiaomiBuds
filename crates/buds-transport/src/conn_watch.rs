//! Zero-polling Windows OS Bluetooth connection-state watcher.
//!
//! Uses `Windows.Devices.Enumeration.DeviceWatcher` over `AssociationEndpoint` metadata
//! (`System.Devices.Aep.IsConnected`) for paired Classic BR/EDR and BLE devices.
//!
//! Crucially, this watcher **never** opens a `BluetoothDevice`, `BluetoothLEDevice`,
//! `GattSession`, or `StreamSocket` handle, so it holds zero Bluetooth / `MiWear` control
//! locks while disconnected.

#[cfg(any(windows, test))]
use std::collections::{HashMap, HashSet};

use tokio::sync::mpsc;

#[cfg(any(windows, test))]
use crate::parse_mac_from_device_id;
use crate::{TransportError, TransportKind};

/// Pure state machine tracking per-endpoint OS connection transitions across initial
/// enumeration, live updates, removals, and post-restart reconciliation.
#[cfg(any(windows, test))]
#[derive(Debug, Default)]
pub(crate) struct WatchState {
    known_connected: HashMap<String, bool>,
    prev_connected_before_restart: HashSet<String>,
    emit_initial_connected: bool,
    initial_done: bool,
}

#[cfg(any(windows, test))]
impl WatchState {
    pub(crate) fn new(
        emit_initial_connected: bool,
        prev_connected_before_restart: HashSet<String>,
    ) -> Self {
        Self {
            known_connected: HashMap::new(),
            prev_connected_before_restart,
            emit_initial_connected,
            initial_done: false,
        }
    }

    pub(crate) fn snapshot_connected(&self) -> HashSet<String> {
        let mut ids: HashSet<String> = self
            .known_connected
            .iter()
            .filter(|&(_, &connected)| connected)
            .map(|(id, _)| id.clone())
            .collect();
        ids.extend(self.prev_connected_before_restart.iter().cloned());
        ids
    }

    pub(crate) fn on_added(
        &mut self,
        id: String,
        is_conn: bool,
        transport: TransportKind,
    ) -> Option<OsConnectionEvent> {
        let was_connected_before_restart = self.prev_connected_before_restart.remove(&id);
        let prev = self.known_connected.insert(id.clone(), is_conn);
        if (self.initial_done || self.emit_initial_connected) && is_conn && prev != Some(true) {
            let mac_address = parse_mac_from_device_id(&id);
            Some(OsConnectionEvent {
                device_id: id,
                mac_address,
                transport,
                connected: true,
            })
        } else if !is_conn && was_connected_before_restart {
            let mac_address = parse_mac_from_device_id(&id);
            Some(OsConnectionEvent {
                device_id: id,
                mac_address,
                transport,
                connected: false,
            })
        } else {
            None
        }
    }

    pub(crate) fn on_updated(
        &mut self,
        id: String,
        is_conn: bool,
        transport: TransportKind,
    ) -> Option<OsConnectionEvent> {
        let was_connected_before_restart = self.prev_connected_before_restart.remove(&id);
        let prev = self.known_connected.insert(id.clone(), is_conn);
        let connected_live = is_conn
            && (prev == Some(false)
                || ((self.initial_done || self.emit_initial_connected) && prev != Some(true)));
        let disconnected_live = !is_conn && (prev == Some(true) || was_connected_before_restart);
        if connected_live || disconnected_live {
            let mac_address = parse_mac_from_device_id(&id);
            Some(OsConnectionEvent {
                device_id: id,
                mac_address,
                transport,
                connected: is_conn,
            })
        } else {
            None
        }
    }

    pub(crate) fn on_removed(
        &mut self,
        id: String,
        transport: TransportKind,
    ) -> Option<OsConnectionEvent> {
        let was_prev = self.prev_connected_before_restart.remove(&id);
        if self.known_connected.remove(&id) == Some(true) || was_prev {
            let mac_address = parse_mac_from_device_id(&id);
            Some(OsConnectionEvent {
                device_id: id,
                mac_address,
                transport,
                connected: false,
            })
        } else {
            None
        }
    }

    pub(crate) fn on_enumeration_completed(
        &mut self,
        transport: TransportKind,
    ) -> Vec<OsConnectionEvent> {
        self.initial_done = true;
        self.prev_connected_before_restart
            .drain()
            .map(|id| {
                let mac_address = parse_mac_from_device_id(&id);
                OsConnectionEvent {
                    device_id: id,
                    mac_address,
                    transport,
                    connected: false,
                }
            })
            .collect()
    }
}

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
    use std::collections::HashSet;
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
    use crate::TransportError;
    use crate::TransportKind;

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

    use super::WatchState;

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
        exited: Arc<(Mutex<bool>, std::sync::Condvar)>,
        thread: Option<JoinHandle<()>>,
    }

    impl WinConnectionWatcher {
        #[allow(clippy::too_many_lines)]
        pub fn start(tx: mpsc::UnboundedSender<OsConnectionEvent>) -> Result<Self, TransportError> {
            let (ctrl_tx, ctrl_rx) = std_mpsc::channel::<CtrlMsg>();
            let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), TransportError>>(1);
            let exited = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
            let exited_thread = Arc::clone(&exited);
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
                    let (lock, cvar) = &*exited_thread;
                    if let Ok(mut done) = lock.lock() {
                        *done = true;
                        cvar.notify_all();
                    }
                })
                .map_err(|e| TransportError::Platform(format!("conn_watch thread failed: {e}")))?;

            match init_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Self {
                    ctrl_tx,
                    exited,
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
                crate::join_with_timeout(handle, &self.exited, Duration::from_millis(1_500));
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

        let state = Arc::new(Mutex::new(WatchState::new(
            emit_initial_connected,
            prev_connected,
        )));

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
                    if let Ok(mut guard) = state.lock()
                        && let Some(ev) = guard.on_added(id, is_conn, transport)
                    {
                        let _ = tx.send(ev);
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
        // or an unknown -> true transition once initial enumeration completes (or on post-restart).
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
                    if let Ok(mut guard) = state.lock()
                        && let Some(ev) = guard.on_updated(id, is_conn, transport)
                    {
                        let _ = tx.send(ev);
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
                        && let Some(ev) = guard.on_removed(id, transport)
                    {
                        let _ = tx.send(ev);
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
                        for ev in guard.on_enumeration_completed(transport) {
                            let _ = tx.send(ev);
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

#[cfg(test)]
mod tests {
    use super::*;

    const DEV_A: &str = "Bluetooth#Bluetoothaa:bb:cc:dd:ee:ff-11:22:33:44:55:66";
    const DEV_B: &str = "BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff-AA:BB:CC:DD:EE:FF";

    #[test]
    fn initial_enumeration_suppresses_initial_connected_and_emits_live_transitions() {
        let mut st = WatchState::new(false, HashSet::new());
        // Initial Added(connected=true) is suppressed when emit_initial_connected=false.
        assert_eq!(
            st.on_added(DEV_A.into(), true, TransportKind::SppRfcomm),
            None
        );
        assert_eq!(
            st.on_added(DEV_B.into(), false, TransportKind::BleGatt),
            None
        );
        assert_eq!(
            st.on_enumeration_completed(TransportKind::SppRfcomm),
            vec![]
        );

        // Live false -> true emits connected=true.
        let ev = st
            .on_updated(DEV_B.into(), true, TransportKind::BleGatt)
            .unwrap();
        assert!(ev.connected);
        assert_eq!(ev.mac_address, Some(0xAABB_CCDD_EEFF));

        // Duplicate true -> true is suppressed.
        assert_eq!(
            st.on_updated(DEV_B.into(), true, TransportKind::BleGatt),
            None
        );

        // Live true -> false emits connected=false.
        let ev = st
            .on_updated(DEV_B.into(), false, TransportKind::BleGatt)
            .unwrap();
        assert!(!ev.connected);
    }

    #[test]
    fn post_restart_reconciliation_and_updated_before_added_race() {
        // Regression for B23: Updated arriving before Added on post-restart enumeration.
        let prev: HashSet<String> = [DEV_A.to_string()].into_iter().collect();
        let mut st = WatchState::new(true, prev);

        // DEV_B gets Updated(true) BEFORE Added(true) while initial_done == false.
        let ev = st
            .on_updated(DEV_B.into(), true, TransportKind::BleGatt)
            .expect("post-restart Updated(true) before Added must emit connected=true");
        assert!(ev.connected);
        // Subsequent Added(true) must not double-emit.
        assert_eq!(
            st.on_added(DEV_B.into(), true, TransportKind::BleGatt),
            None
        );

        // DEV_A was connected before restart and never reappeared -> EnumerationCompleted emits disconnect.
        let drained = st.on_enumeration_completed(TransportKind::SppRfcomm);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].device_id, DEV_A);
        assert!(!drained[0].connected);
    }

    #[test]
    fn removed_and_snapshot_connected_cover_both_maps() {
        let prev: HashSet<String> = [DEV_A.to_string()].into_iter().collect();
        let mut st = WatchState::new(true, prev);
        let _ = st.on_added(DEV_B.into(), true, TransportKind::BleGatt);

        let snap = st.snapshot_connected();
        assert!(snap.contains(DEV_A));
        assert!(snap.contains(DEV_B));

        let ev = st
            .on_removed(DEV_A.into(), TransportKind::SppRfcomm)
            .unwrap();
        assert!(!ev.connected);
        assert!(!st.snapshot_connected().contains(DEV_A));
    }
}
