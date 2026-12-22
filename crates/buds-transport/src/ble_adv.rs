//! Passive `WinRT` `BluetoothLEAdvertisementWatcher` for Xiaomi Fast Connect adverts:
//! - AD type `0x16` Service Data (`0xFD2D`, `[0x2D, 0xFD]` prefix)
//! - AD type `0xFF` Manufacturer Specific Data (`[0xFF, 0xFF, 0x16, 0x01]` prefix)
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

/// Handle that stops the passive `0xFD2D` watcher when dropped.
#[derive(Debug)]
pub struct PassiveAdvertWatcher {
    #[cfg(windows)]
    ctrl_tx: Option<std::sync::mpsc::Sender<AdvCtrl>>,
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
                let _ = handle.join();
            }
        }
    }
}

impl PassiveAdvertWatcher {
    /// Starts passive BLE scanning for `0xFD2D` service data advertisements.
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
        let stopped_tx = ctrl_tx.clone();

        let thread = std::thread::Builder::new()
            .name("buds-ble-adv-mta".into())
            .spawn(move || {
                let _ = windows_core::init_mta();
                let Ok(watcher) = BluetoothLEAdvertisementWatcher::new() else {
                    tracing::warn!("failed to create BluetoothLEAdvertisementWatcher");
                    return;
                };
                if let Err(err) = watcher.SetScanningMode(BluetoothLEScanningMode::Passive) {
                    tracing::warn!(?err, "failed to set passive BLE scan mode");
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
                        let sections = adv.GetSectionsByType(0x16)?;

                        for section in sections {
                            let buffer = section.Data()?;
                            let reader = DataReader::FromBuffer(&buffer)?;
                            let len = reader.UnconsumedBufferLength()? as usize;
                            if len < 22 {
                                continue;
                            }
                            let mut bytes = vec![0u8; len];
                            reader.ReadBytes(&mut bytes)?;
                            if bytes[0] == 0x2D
                                && bytes[1] == 0xFD
                                && let Ok(parsed) = FastConnectAdvert::parse(&bytes)
                            {
                                let _ = tx.send(AdvertEvent {
                                    ble_address,
                                    rssi_dbm,
                                    advert: parsed,
                                });
                            }
                        }

                        let mfg_sections = adv.GetSectionsByType(0xFF)?;

                        for section in mfg_sections {
                            let buffer = section.Data()?;
                            let reader = DataReader::FromBuffer(&buffer)?;
                            let len = reader.UnconsumedBufferLength()? as usize;
                            if len < 26 {
                                continue;
                            }
                            let mut bytes = vec![0u8; len];
                            reader.ReadBytes(&mut bytes)?;
                            if bytes[0] == 0xFF
                                && bytes[1] == 0xFF
                                && bytes[2] == 0x16
                                && bytes[3] == 0x01
                                && let Ok(parsed) =
                                    FastConnectAdvert::parse_manufacturer_data(&bytes)
                            {
                                let _ = tx.send(AdvertEvent {
                                    ble_address,
                                    rssi_dbm,
                                    advert: parsed,
                                });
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

                let Ok(rx_token) = watcher.Received(&handler) else {
                    tracing::warn!("failed to subscribe to BLE advertisement events");
                    return;
                };
                let stopped_token = watcher.Stopped(&stopped_handler).ok();

                let mut backoff = Duration::from_secs(2);
                let max_backoff = Duration::from_secs(30);

                loop {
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
                    match ctrl_rx.recv_timeout(backoff) {
                        Ok(AdvCtrl::Stop)
                        | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                        Ok(AdvCtrl::WatcherStopped)
                        | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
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
            })
            .map_err(|e| TransportError::Platform(e.to_string()))?;

        Ok(Self {
            ctrl_tx: Some(ctrl_tx),
            thread: Some(thread),
        })
    }
}
