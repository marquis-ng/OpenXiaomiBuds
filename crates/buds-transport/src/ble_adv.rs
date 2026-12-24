//! Passive `WinRT` `BluetoothLEAdvertisementWatcher` for Xiaomi Fast Connect adverts:
//! - AD type `0x16` Service Data (`0xFD2D`, `[0x2D, 0xFD]` prefix)
//! - AD type `0xFF` Manufacturer Specific Data (`[cid_hi, cid_lo, 0x16|0x17, 0x01]` prefix)
//!
//! Runs on a dedicated MTA thread (`windows_core::init_mta()`) so it never interferes
//! with the `WinUI` 3 STA UI thread, and automatically re-arms after Sleep/Wake or
//! Windows Bluetooth radio toggles.

use tokio::sync::mpsc;

use crate::{AdvertEvent, TransportError};

#[cfg(windows)]
enum AdvCtrl {
    Stop,
    WatcherStopped,
}

/// Handle that stops the passive Fast Connect (`0xFD2D`/`0xFF`) watcher when dropped.
#[derive(Debug)]
pub struct PassiveAdvertWatcher {
    #[cfg(windows)]
    ctrl_tx: Option<std::sync::mpsc::Sender<AdvCtrl>>,
    #[cfg(windows)]
    exited: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(not(windows))]
    _phantom: (),
}

impl Drop for PassiveAdvertWatcher {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if let Some(tx) = self.ctrl_tx.take() {
                let _ = tx.send(AdvCtrl::Stop);
            }
            if let Some(handle) = self.thread.take() {
                crate::join_with_timeout(
                    handle,
                    &self.exited,
                    std::time::Duration::from_millis(1_500),
                );
            }
        }
    }
}

impl PassiveAdvertWatcher {
    /// Starts passive BLE scanning for Xiaomi Fast Connect (`0xFD2D` and `0xFF`) advertisements.
    #[cfg(not(windows))]
    pub fn start(_tx: mpsc::UnboundedSender<AdvertEvent>) -> Result<Self, TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_lines)]
    pub fn start(tx: mpsc::UnboundedSender<AdvertEvent>) -> Result<Self, TransportError> {
        use std::time::{Duration, Instant};

        use buds_protocol::advert::FastConnectAdvert;
        use windows::Devices::Bluetooth::Advertisement::{
            BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementWatcherStoppedEventArgs, BluetoothLEScanningMode,
        };
        use windows::Foundation::TypedEventHandler;
        use windows::Storage::Streams::DataReader;
        use windows_core::Ref;

        let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel::<AdvCtrl>();
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), TransportError>>(1);
        let exited = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let exited_thread = std::sync::Arc::clone(&exited);
        let stopped_tx = ctrl_tx.clone();

        let thread = std::thread::Builder::new()
            .name("buds-ble-adv-mta".into())
            .spawn(move || {
                let _ = windows_core::init_mta();
                let watcher = match BluetoothLEAdvertisementWatcher::new() {
                    Ok(w) => w,
                    Err(err) => {
                        tracing::warn!(?err, "failed to create BluetoothLEAdvertisementWatcher");
                        let _ = init_tx.send(Err(TransportError::Platform(format!(
                            "BluetoothLEAdvertisementWatcher::new failed: {err}"
                        ))));
                        return;
                    }
                };
                if let Err(err) = watcher.SetScanningMode(BluetoothLEScanningMode::Passive) {
                    tracing::warn!(?err, "failed to set passive BLE scan mode");
                    let _ = init_tx.send(Err(TransportError::Platform(format!(
                        "SetScanningMode failed: {err}"
                    ))));
                    return;
                }
                let _ = watcher.SetAllowExtendedAdvertisements(true);

                let handler = TypedEventHandler::<
                    BluetoothLEAdvertisementWatcher,
                    BluetoothLEAdvertisementReceivedEventArgs,
                >::new(
                    move |_sender, args: Ref<'_, BluetoothLEAdvertisementReceivedEventArgs>| {
                        let Some(args) = args.as_ref() else {
                            return Ok(());
                        };
                        let ble_address = args.BluetoothAddress()?;
                        let rssi_dbm = args.RawSignalStrengthInDBm()?;
                        let adv = args.Advertisement()?;
                        if let Ok(sections) = adv.GetSectionsByType(0x16) {
                            for section in sections {
                                let Ok(buffer) = section.Data() else { continue };
                                let Ok(reader) = DataReader::FromBuffer(&buffer) else {
                                    continue;
                                };
                                let Ok(len) = reader.UnconsumedBufferLength() else {
                                    continue;
                                };
                                let len = len as usize;
                                if len < 18 {
                                    continue;
                                }
                                let mut bytes = vec![0u8; len];
                                if reader.ReadBytes(&mut bytes).is_err() {
                                    continue;
                                }
                                if let Ok(parsed) = FastConnectAdvert::parse(&bytes) {
                                    let _ = tx.send(AdvertEvent {
                                        ble_address,
                                        rssi_dbm,
                                        advert: parsed,
                                    });
                                }
                            }
                        }

                        if let Ok(mfg_sections) = adv.GetSectionsByType(0xFF) {
                            for section in mfg_sections {
                                let Ok(buffer) = section.Data() else { continue };
                                let Ok(reader) = DataReader::FromBuffer(&buffer) else {
                                    continue;
                                };
                                let Ok(len) = reader.UnconsumedBufferLength() else {
                                    continue;
                                };
                                let len = len as usize;
                                if len < 26 {
                                    continue;
                                }
                                let mut bytes = vec![0u8; len];
                                if reader.ReadBytes(&mut bytes).is_err() {
                                    continue;
                                }
                                if let Ok(parsed) =
                                    FastConnectAdvert::parse_manufacturer_data(&bytes)
                                {
                                    let _ = tx.send(AdvertEvent {
                                        ble_address,
                                        rssi_dbm,
                                        advert: parsed,
                                    });
                                }
                            }
                        }
                        Ok(())
                    },
                );

                let stopped_handler = TypedEventHandler::<
                    BluetoothLEAdvertisementWatcher,
                    BluetoothLEAdvertisementWatcherStoppedEventArgs,
                >::new(move |_sender, _args| {
                    let _ = stopped_tx.send(AdvCtrl::WatcherStopped);
                    Ok(())
                });

                let rx_token = match watcher.Received(&handler) {
                    Ok(tok) => tok,
                    Err(err) => {
                        tracing::warn!(?err, "failed to subscribe to BLE advertisement events");
                        let _ = init_tx.send(Err(TransportError::Platform(format!(
                            "watcher.Received failed: {err}"
                        ))));
                        return;
                    }
                };
                let stopped_token = match watcher.Stopped(&stopped_handler) {
                    Ok(tok) => Some(tok),
                    Err(err) => {
                        tracing::warn!(
                            ?err,
                            "failed to subscribe to BLE advertisement watcher Stopped event"
                        );
                        None
                    }
                };
                let _ = init_tx.send(Ok(()));

                let mut backoff = Duration::from_secs(2);
                let max_backoff = Duration::from_secs(30);

                'outer: loop {
                    // Drain any stale WatcherStopped notifications queued before re-arming.
                    loop {
                        match ctrl_rx.try_recv() {
                            Ok(AdvCtrl::WatcherStopped) => {}
                            Ok(AdvCtrl::Stop)
                            | Err(std::sync::mpsc::TryRecvError::Disconnected) => break 'outer,
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        }
                    }

                    let started_at = Instant::now();
                    let mut healthy_run = false;
                    match watcher.Start() {
                        Ok(()) => match ctrl_rx.recv() {
                            Ok(AdvCtrl::WatcherStopped) => {
                                if started_at.elapsed() >= Duration::from_secs(5) {
                                    backoff = Duration::from_secs(2);
                                    healthy_run = true;
                                }
                                tracing::debug!(
                                    "BLE advert watcher stopped (sleep/radio toggle); re-arming"
                                );
                            }
                            Ok(AdvCtrl::Stop) | Err(_) => break,
                        },
                        Err(err) => {
                            tracing::debug!(?err, "BLE advert watcher start failed; backing off");
                        }
                    }

                    // Wait with capped exponential backoff before restarting, exiting immediately on Stop.
                    let retry_at = Instant::now() + backoff;
                    let mut should_exit = false;
                    loop {
                        let remaining = retry_at.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        match ctrl_rx.recv_timeout(remaining) {
                            Ok(AdvCtrl::Stop)
                            | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                should_exit = true;
                                break;
                            }
                            Ok(AdvCtrl::WatcherStopped) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        }
                    }
                    if should_exit {
                        break;
                    }
                    if !healthy_run {
                        backoff = (backoff * 2).min(max_backoff);
                    }
                }

                let _ = watcher.Stop();
                if let Some(tok) = stopped_token {
                    let _ = watcher.RemoveStopped(tok);
                }
                let _ = watcher.RemoveReceived(rx_token);
                let (lock, cvar) = &*exited_thread;
                if let Ok(mut done) = lock.lock() {
                    *done = true;
                    cvar.notify_all();
                }
            })
            .map_err(|e| TransportError::Platform(e.to_string()))?;

        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                ctrl_tx: Some(ctrl_tx),
                exited,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let _ = ctrl_tx.send(AdvCtrl::Stop);
                tracing::warn!("BLE advert watcher timed out during startup; detaching thread");
                Err(TransportError::Platform(
                    "BLE advert watcher startup timed out".to_string(),
                ))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                Err(TransportError::Platform(
                    "BLE advert watcher thread exited before completing initialization".to_string(),
                ))
            }
        }
    }
}
