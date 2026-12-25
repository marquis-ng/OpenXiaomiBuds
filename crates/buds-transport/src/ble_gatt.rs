//! Windows `WinRT` BLE GATT client for service `0000AF00` (`AF07`/`AF08`, fallback `AF05`/`AF06`)
//! and strictly filtered dual-mode paired Bluetooth device enumeration (BLE + Classic BR/EDR).
//!
//! All `WinRT` calls execute on background MTA threads and never touch the `WinUI` 3 STA thread.

use std::time::Duration;

use tokio::sync::mpsc;

use crate::{PairedDevice, PairedDeviceScan, TransportError};

/// Enumerates paired Windows Bluetooth devices across both BLE and Classic BR/EDR,
/// strictly excluding non-earbud devices (mice, keyboards, controllers, phones, printers, etc.)
/// via cached `AssociationEndpoint` properties and deduplicating dual-mode entries by
/// `ContainerId` or MAC address.
pub fn list_paired_devices(known_ids: &[String]) -> Result<Vec<PairedDevice>, TransportError> {
    list_paired_devices_scan(known_ids).map(|scan| scan.devices)
}

/// Enumerates paired Windows Bluetooth devices across both BLE and Classic BR/EDR, returning
/// per-transport success flags so callers can preserve cached dual-mode metadata on partial failure.
#[cfg(not(windows))]
pub fn list_paired_devices_scan(_known_ids: &[String]) -> Result<PairedDeviceScan, TransportError> {
    Err(TransportError::UnsupportedPlatform)
}

#[cfg(windows)]
#[allow(clippy::too_many_lines)]
pub fn list_paired_devices_scan(known_ids: &[String]) -> Result<PairedDeviceScan, TransportError> {
    use std::time::Duration;

    use crate::winrt_async::await_op_with_timeout;
    use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
    use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
    use windows::Foundation::{IPropertyValue, PropertyType};
    use windows_collections::{IIterable, IMapView};
    use windows_core::{GUID, HSTRING, IInspectable, Interface, h};

    use crate::{
        DeviceFilterMeta, is_xiaomi_earbud_candidate, parse_mac_from_device_id,
        passes_non_hid_filter,
    };

    fn lookup_u16(props: &IMapView<HSTRING, IInspectable>, key: &HSTRING) -> Option<u16> {
        let pv = props.Lookup(key).ok()?.cast::<IPropertyValue>().ok()?;
        match pv.Type().ok()? {
            PropertyType::UInt16 => pv.GetUInt16().ok(),
            PropertyType::UInt32 => pv.GetUInt32().ok().and_then(|v| u16::try_from(v).ok()),
            PropertyType::Int32 => pv.GetInt32().ok().and_then(|v| u16::try_from(v).ok()),
            _ => None,
        }
    }

    fn lookup_bool(props: &IMapView<HSTRING, IInspectable>, key: &HSTRING) -> Option<bool> {
        let pv = props.Lookup(key).ok()?.cast::<IPropertyValue>().ok()?;
        if pv.Type().ok()? == PropertyType::Boolean {
            pv.GetBoolean().ok()
        } else {
            None
        }
    }

    fn lookup_string(props: &IMapView<HSTRING, IInspectable>, key: &HSTRING) -> Option<String> {
        let pv = props.Lookup(key).ok()?.cast::<IPropertyValue>().ok()?;
        if pv.Type().ok()? == PropertyType::String {
            pv.GetString().ok().map(|s| String::from_utf16_lossy(&s))
        } else {
            None
        }
    }

    fn lookup_guid(props: &IMapView<HSTRING, IInspectable>, key: &HSTRING) -> Option<GUID> {
        let pv = props.Lookup(key).ok()?.cast::<IPropertyValue>().ok()?;
        if pv.Type().ok()? == PropertyType::Guid {
            pv.GetGuid().ok()
        } else {
            None
        }
    }

    fn lookup_string_array(props: &IMapView<HSTRING, IInspectable>, key: &HSTRING) -> Vec<String> {
        let Ok(val) = props.Lookup(key) else {
            return Vec::new();
        };
        let Ok(pv) = val.cast::<IPropertyValue>() else {
            return Vec::new();
        };
        if pv.Type().ok() != Some(PropertyType::StringArray) {
            return Vec::new();
        }
        let mut raw = windows_core::Array::<HSTRING>::new();
        if pv.GetStringArray(&mut raw).is_ok() {
            raw.iter().map(|s| String::from_utf16_lossy(s)).collect()
        } else {
            Vec::new()
        }
    }

    fn extract_meta(name: &str, info: &DeviceInformation) -> (DeviceFilterMeta, Option<GUID>) {
        let mut meta = DeviceFilterMeta {
            name: name.to_string(),
            ..DeviceFilterMeta::default()
        };
        let mut container_id = None;
        if let Ok(props) = info.Properties() {
            meta.cod_major = lookup_u16(&props, h!("System.Devices.Aep.Bluetooth.Cod.Major"));
            meta.cod_services_audio = lookup_bool(
                &props,
                h!("System.Devices.Aep.Bluetooth.Cod.Services.Audio"),
            );
            meta.ble_appearance =
                lookup_u16(&props, h!("System.Devices.Aep.Bluetooth.Le.Appearance"));
            meta.ble_appearance_category = lookup_u16(
                &props,
                h!("System.Devices.Aep.Bluetooth.Le.Appearance.Category"),
            );
            meta.aep_categories = lookup_string_array(&props, h!("System.Devices.Aep.Category"));
            meta.model_name = lookup_string(&props, h!("System.Devices.Aep.ModelName"));
            meta.manufacturer = lookup_string(&props, h!("System.Devices.Manufacturer"));
            container_id = lookup_guid(&props, h!("System.Devices.Aep.ContainerId"));
        }
        (meta, container_id)
    }

    let _ = windows_core::init_mta();
    let additional_props: IIterable<HSTRING> = vec![
        h!("System.Devices.Aep.Bluetooth.Cod.Major").clone(),
        h!("System.Devices.Aep.Bluetooth.Cod.Services.Audio").clone(),
        h!("System.Devices.Aep.Bluetooth.Le.Appearance").clone(),
        h!("System.Devices.Aep.Bluetooth.Le.Appearance.Category").clone(),
        h!("System.Devices.Aep.Category").clone(),
        h!("System.Devices.Aep.ContainerId").clone(),
        h!("System.Devices.Aep.ModelName").clone(),
        h!("System.Devices.Manufacturer").clone(),
        h!("System.Devices.Aep.IsConnected").clone(),
    ]
    .into();

    let mut entries: Vec<(PairedDevice, Option<GUID>)> = Vec::new();

    let mut ble_err: Option<TransportError> = None;
    let mut classic_err: Option<TransportError> = None;

    // 1. Paired BLE devices (AssociationEndpoint with cached properties).
    let ble_res = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
        .map_err(|e| TransportError::Platform(e.to_string()))
        .and_then(|selector| {
            DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
                &selector,
                &additional_props,
                DeviceInformationKind::AssociationEndpoint,
            )
            .map_err(|e| TransportError::Platform(e.to_string()))
        })
        .and_then(|op| await_op_with_timeout(&op, Duration::from_secs(5)));
    match ble_res {
        Ok(collection) => {
            for info in collection {
                let Ok(id_h) = info.Id() else { continue };
                let Ok(name_h) = info.Name() else { continue };
                let id = String::from_utf16_lossy(&id_h);
                let name = String::from_utf16_lossy(&name_h);
                let (meta, container_id) = extract_meta(&name, &info);
                let ble_address = parse_mac_from_device_id(&id);
                let known_match = known_ids.iter().any(|kid| kid == &id)
                    || ble_address.is_some_and(|mac| {
                        known_ids
                            .iter()
                            .any(|kid| parse_mac_from_device_id(kid) == Some(mac))
                    });
                if !(is_xiaomi_earbud_candidate(&meta)
                    || (known_match && passes_non_hid_filter(&meta)))
                {
                    continue;
                }
                let is_connected = info
                    .Properties()
                    .ok()
                    .and_then(|props| lookup_bool(&props, h!("System.Devices.Aep.IsConnected")))
                    .unwrap_or(false);
                let valid_container = container_id.filter(|g| *g != GUID::zeroed());
                entries.push((
                    PairedDevice {
                        id: id.clone(),
                        name,
                        ble_id: Some(id),
                        ble_address,
                        edr_address: None,
                        container_id: valid_container.as_ref().map(GUID::to_u128),
                        ble_connected: is_connected,
                        edr_connected: false,
                        is_connected,
                    },
                    valid_container,
                ));
            }
        }
        Err(err) => {
            tracing::warn!(%err, "WinRT paired BLE device enumeration failed");
            ble_err = Some(err);
        }
    }

    // 2. Paired Classic BR/EDR devices (needed for RFCOMM/SPP fallback).
    let classic_res = BluetoothDevice::GetDeviceSelectorFromPairingState(true)
        .map_err(|e| TransportError::Platform(e.to_string()))
        .and_then(|selector| {
            DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
                &selector,
                &additional_props,
                DeviceInformationKind::AssociationEndpoint,
            )
            .map_err(|e| TransportError::Platform(e.to_string()))
        })
        .and_then(|op| await_op_with_timeout(&op, Duration::from_secs(5)));
    match classic_res {
        Ok(collection) => {
            for info in collection {
                let Ok(id_h) = info.Id() else { continue };
                let Ok(name_h) = info.Name() else { continue };
                let id = String::from_utf16_lossy(&id_h);
                let name = String::from_utf16_lossy(&name_h);
                let (meta, container_id) = extract_meta(&name, &info);
                let edr_address = parse_mac_from_device_id(&id);
                let valid_container = container_id.filter(|g| *g != GUID::zeroed());
                let container_match = valid_container.is_some()
                    && entries.iter().any(|(_, cid)| *cid == valid_container);
                let known_match = known_ids.iter().any(|kid| kid == &id)
                    || edr_address.is_some_and(|mac| {
                        known_ids
                            .iter()
                            .any(|kid| parse_mac_from_device_id(kid) == Some(mac))
                    });
                if !(is_xiaomi_earbud_candidate(&meta)
                    || ((known_match || container_match) && passes_non_hid_filter(&meta)))
                {
                    continue;
                }
                let is_connected = info
                    .Properties()
                    .ok()
                    .and_then(|props| lookup_bool(&props, h!("System.Devices.Aep.IsConnected")))
                    .unwrap_or(false);

                // Merge with an existing BLE entry strictly by ContainerId or MAC address
                // (never by name alone, so two pairs of the same model stay distinct).
                let matched = entries.iter_mut().find(|(d, cid)| {
                    (valid_container.is_some() && *cid == valid_container)
                        || (edr_address.is_some()
                            && (d.ble_address == edr_address || d.edr_address == edr_address))
                });
                if let Some((existing, cid)) = matched {
                    existing.edr_address = edr_address.or(existing.edr_address);
                    existing.edr_connected |= is_connected;
                    existing.is_connected = existing.ble_connected || existing.edr_connected;
                    if existing.name.trim().is_empty() && !name.trim().is_empty() {
                        existing.name = name;
                    }
                    if cid.is_none() {
                        *cid = valid_container;
                    }
                    if existing.container_id.is_none() {
                        existing.container_id = valid_container.as_ref().map(GUID::to_u128);
                    }
                } else {
                    entries.push((
                        PairedDevice {
                            id,
                            name,
                            ble_id: None,
                            ble_address: None,
                            edr_address,
                            container_id: valid_container.as_ref().map(GUID::to_u128),
                            ble_connected: false,
                            edr_connected: is_connected,
                            is_connected,
                        },
                        valid_container,
                    ));
                }
            }
        }
        Err(err) => {
            tracing::warn!(%err, "WinRT paired Classic device enumeration failed");
            classic_err = Some(err);
        }
    }

    let ble_ok = ble_err.is_none();
    let classic_ok = classic_err.is_none();
    if let (Some(b_err), Some(c_err)) = (ble_err, classic_err) {
        return Err(TransportError::Platform(format!(
            "Bluetooth device enumeration failed (BLE: {b_err}; Classic: {c_err})"
        )));
    }

    let mut devices: Vec<PairedDevice> = entries.into_iter().map(|(d, _)| d).collect();
    devices.sort_by(|a, b| {
        b.is_connected
            .cmp(&a.is_connected)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(PairedDeviceScan {
        devices,
        ble_ok,
        classic_ok,
    })
}

/// Active BLE GATT link to a device's `0000AF00` control service.
pub struct BleGattLink {
    #[cfg(windows)]
    inner: win_impl::WinBleGatt,
    #[cfg(not(windows))]
    _phantom: (),
}

impl std::fmt::Debug for BleGattLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BleGattLink").finish_non_exhaustive()
    }
}

impl BleGattLink {
    /// Connects to a paired BLE device by Windows device ID, discovers `0xAF00`, enables
    /// notifications on `AF08` (or `AF06`), and returns `(link, incoming_rx)`.
    #[cfg(not(windows))]
    pub fn connect_by_id(
        _device_id: &str,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn connect_by_id(
        device_id: &str,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), TransportError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (inner, _max_pdu_size) = win_impl::WinBleGatt::connect_by_id(device_id, tx)?;
        Ok((Self { inner }, rx))
    }

    /// Connects directly to a live 48-bit BLE address (e.g. observed in a `0xFD2D` advertisement),
    /// discovers `0xAF00`, and enables notifications.
    #[cfg(not(windows))]
    pub fn connect_by_address(
        _ble_address: u64,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn connect_by_address(
        ble_address: u64,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), TransportError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (inner, _max_pdu_size) = win_impl::WinBleGatt::connect_by_address(ble_address, tx)?;
        Ok((Self { inner }, rx))
    }

    /// Writes bytes to the control characteristic using the negotiated GATT write option.
    #[cfg(not(windows))]
    pub fn write(&self, _data: &[u8]) -> Result<(), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn write(&self, data: &[u8]) -> Result<(), TransportError> {
        self.write_with_timeout(data, Duration::from_secs(2))
    }

    /// Writes bytes to the control characteristic with a bounded per-call timeout.
    #[cfg(not(windows))]
    pub fn write_with_timeout(
        &self,
        _data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn write_with_timeout(&self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
        self.inner.write_with_timeout(data, timeout)
    }

    /// Returns `true` if the GATT link has been closed or disconnected.
    #[cfg(not(windows))]
    pub fn is_closed(&self) -> bool {
        true
    }

    #[cfg(windows)]
    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }

    /// Cleanly disables notifications and closes GATT handles without unpairing or touching A2DP/HFP.
    #[cfg(not(windows))]
    pub fn close(self) {}

    #[cfg(windows)]
    pub fn close(self) {
        self.inner.close();
    }
}

#[cfg(windows)]
mod win_impl {
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use buds_protocol::{
        UUID_GATT_NOTIFY_ALT, UUID_GATT_NOTIFY_PRIMARY, UUID_GATT_SERVICE, UUID_GATT_WRITE_ALT,
        UUID_GATT_WRITE_PRIMARY,
    };
    use tokio::sync::mpsc;
    use windows::Devices::Bluetooth::GenericAttributeProfile::{
        GattCharacteristic, GattCharacteristicProperties,
        GattClientCharacteristicConfigurationDescriptorValue, GattCommunicationStatus,
        GattDeviceService, GattSession, GattSessionStatus, GattSessionStatusChangedEventArgs,
        GattValueChangedEventArgs, GattWriteOption,
    };
    use windows::Devices::Bluetooth::{
        BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::{DataReader, DataWriter};
    use windows_core::{GUID, HSTRING, IInspectable, Ref};

    use crate::TransportError;
    use crate::winrt_async::await_op_with_timeout;

    const BLE_OP_TIMEOUT: Duration = Duration::from_secs(5);
    const CCCD_CLOSE_TIMEOUT: Duration = Duration::from_millis(300);

    pub struct WinBleGatt {
        device: BluetoothLEDevice,
        conn_token: Option<i64>,
        session: Option<GattSession>,
        pdu_token: Option<i64>,
        sess_status_token: Option<i64>,
        service: GattDeviceService,
        write_char: GattCharacteristic,
        notify_char: GattCharacteristic,
        notify_token: i64,
        incoming_tx: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
        max_pdu: Arc<AtomicU16>,
        write_option: GattWriteOption,
        closed: bool,
    }

    fn status_name(status: GattCommunicationStatus) -> String {
        match status {
            GattCommunicationStatus::Success => "Success".to_string(),
            GattCommunicationStatus::Unreachable => "Unreachable".to_string(),
            GattCommunicationStatus::ProtocolError => "ProtocolError".to_string(),
            GattCommunicationStatus::AccessDenied => "AccessDenied".to_string(),
            other => format!("Unknown({})", other.0),
        }
    }

    const BLE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

    fn step_timeout(deadline: Instant) -> Result<Duration, TransportError> {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(TransportError::Timeout(
                u64::try_from(BLE_CONNECT_TIMEOUT.as_millis()).unwrap_or(15_000),
            ));
        }
        Ok(rem.min(BLE_OP_TIMEOUT))
    }

    impl WinBleGatt {
        pub fn connect_by_id(
            device_id: &str,
            incoming_tx: mpsc::UnboundedSender<Vec<u8>>,
        ) -> Result<(Self, u16), TransportError> {
            let _ = windows_core::init_mta();
            let deadline = Instant::now() + BLE_CONNECT_TIMEOUT;
            let id = HSTRING::from(device_id);
            let op = BluetoothLEDevice::FromIdAsync(&id)
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            let device = await_op_with_timeout(&op, step_timeout(deadline)?)?;
            Self::connect_device(device, incoming_tx, deadline)
        }

        pub fn connect_by_address(
            ble_address: u64,
            incoming_tx: mpsc::UnboundedSender<Vec<u8>>,
        ) -> Result<(Self, u16), TransportError> {
            let _ = windows_core::init_mta();
            let deadline = Instant::now() + BLE_CONNECT_TIMEOUT;
            let op = BluetoothLEDevice::FromBluetoothAddressAsync(ble_address)
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            let device = await_op_with_timeout(&op, step_timeout(deadline)?)?;
            Self::connect_device(device, incoming_tx, deadline)
        }

        #[allow(clippy::too_many_lines)]
        fn connect_device(
            device: BluetoothLEDevice,
            incoming_tx: mpsc::UnboundedSender<Vec<u8>>,
            deadline: Instant,
        ) -> Result<(Self, u16), TransportError> {
            let tx_slot = Arc::new(Mutex::new(Some(incoming_tx)));

            let session = device
                .BluetoothDeviceId()
                .ok()
                .and_then(|dev_id| GattSession::FromDeviceIdAsync(&dev_id).ok())
                .and_then(|op| {
                    step_timeout(deadline)
                        .ok()
                        .and_then(|t| await_op_with_timeout(&op, t).ok())
                });

            let initial_max_pdu = session
                .as_ref()
                .and_then(|s| s.MaxPduSize().ok())
                .unwrap_or(23);
            let max_pdu = Arc::new(AtomicU16::new(initial_max_pdu));

            let pdu_token = session.as_ref().and_then(|s| {
                let pdu_ref = Arc::clone(&max_pdu);
                let handler = TypedEventHandler::<GattSession, IInspectable>::new(
                    move |sender: Ref<'_, GattSession>, _args: Ref<'_, IInspectable>| {
                        if let Some(sess) = sender.as_ref()
                            && let Ok(new_pdu) = sess.MaxPduSize()
                        {
                            pdu_ref.store(new_pdu, Ordering::Relaxed);
                        }
                        Ok(())
                    },
                );
                s.MaxPduSizeChanged(&handler).ok()
            });

            let cleanup_base = |sess_tok: Option<i64>, conn_tok: Option<i64>| {
                if let Some(ref s) = session {
                    if let Some(tok) = pdu_token {
                        let _ = s.RemoveMaxPduSizeChanged(tok);
                    }
                    if let Some(tok) = sess_tok {
                        let _ = s.RemoveSessionStatusChanged(tok);
                    }
                    let _ = s.Close();
                }
                if let Some(tok) = conn_tok {
                    let _ = device.RemoveConnectionStatusChanged(tok);
                }
                let _ = device.Close();
            };

            let target_guid = GUID::from_u128(UUID_GATT_SERVICE);
            let service = discover_control_service(&device, target_guid, deadline)
                .inspect_err(|_| cleanup_base(None, None))?;

            // Register disconnect/close handlers only after `discover_control_service` brings the
            // BLE link up, so stale pre-connect disconnect notifications cannot clear `tx_slot`.
            let sess_status_token = session.as_ref().and_then(|s| {
                let tx_ref = Arc::clone(&tx_slot);
                let handler =
                    TypedEventHandler::<GattSession, GattSessionStatusChangedEventArgs>::new(
                        move |_sender: Ref<'_, GattSession>,
                              args: Ref<'_, GattSessionStatusChangedEventArgs>| {
                            if let Some(args) = args.as_ref()
                                && args.Status().ok() == Some(GattSessionStatus::Closed)
                                && let Ok(mut guard) = tx_ref.lock()
                            {
                                let _ = guard.take();
                            }
                            Ok(())
                        },
                    );
                s.SessionStatusChanged(&handler).ok()
            });

            let conn_token = {
                let tx_ref = Arc::clone(&tx_slot);
                let handler = TypedEventHandler::<BluetoothLEDevice, IInspectable>::new(
                    move |sender: Ref<'_, BluetoothLEDevice>, _args: Ref<'_, IInspectable>| {
                        if let Some(dev) = sender.as_ref()
                            && dev.ConnectionStatus().ok()
                                == Some(BluetoothConnectionStatus::Disconnected)
                            && let Ok(mut guard) = tx_ref.lock()
                        {
                            let _ = guard.take();
                        }
                        Ok(())
                    },
                );
                device.ConnectionStatusChanged(&handler).ok()
            };

            let cleanup_dev_and_session = || cleanup_base(sess_status_token, conn_token);

            if device.ConnectionStatus().ok() == Some(BluetoothConnectionStatus::Disconnected) {
                let _ = service.Close();
                cleanup_dev_and_session();
                return Err(TransportError::Closed);
            }

            // APK `Lua/c$a.onServicesDiscovered` prefers the alternate (`AF07`/`AF08`) Anbei pair
            // when both characteristic pairs are exposed on `0xAF00`, falling back to `AF05`/`AF06`.
            let (write_char, notify_char) = find_pair(
                &service,
                UUID_GATT_WRITE_ALT,
                UUID_GATT_NOTIFY_ALT,
                deadline,
            )
            .or_else(|err| match err {
                TransportError::ControlServiceNotFound(_) | TransportError::GattStatus(_) => {
                    find_pair(
                        &service,
                        UUID_GATT_WRITE_PRIMARY,
                        UUID_GATT_NOTIFY_PRIMARY,
                        deadline,
                    )
                }
                other => Err(other),
            })
            .inspect_err(|_| {
                let _ = service.Close();
                cleanup_dev_and_session();
            })?;

            let handler = {
                let tx_ref = Arc::clone(&tx_slot);
                TypedEventHandler::<GattCharacteristic, GattValueChangedEventArgs>::new(
                    move |_sender, args: Ref<'_, GattValueChangedEventArgs>| {
                        let Some(args) = args.as_ref() else {
                            return Ok(());
                        };
                        let buf = args.CharacteristicValue()?;
                        let reader = DataReader::FromBuffer(&buf)?;
                        let len = reader.UnconsumedBufferLength()? as usize;
                        let mut bytes = vec![0u8; len];
                        reader.ReadBytes(&mut bytes)?;
                        if let Ok(guard) = tx_ref.lock()
                            && let Some(ref tx) = *guard
                        {
                            let _ = tx.send(bytes);
                        }
                        Ok(())
                    },
                )
            };

            let notify_token = notify_char
                .ValueChanged(&handler)
                .inspect_err(|_| {
                    let _ = service.Close();
                    cleanup_dev_and_session();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;

            let cccd_res = step_timeout(deadline).and_then(|t| {
                notify_char
                    .WriteClientCharacteristicConfigurationDescriptorAsync(
                        GattClientCharacteristicConfigurationDescriptorValue::Notify,
                    )
                    .map_err(|e| TransportError::Platform(e.to_string()))
                    .and_then(|op| await_op_with_timeout(&op, t))
            });
            let cccd_status = match cccd_res {
                Ok(status) => status,
                Err(err) => {
                    let _ = notify_char.RemoveValueChanged(notify_token);
                    let _ = service.Close();
                    cleanup_dev_and_session();
                    return Err(err);
                }
            };

            if cccd_status != GattCommunicationStatus::Success {
                let _ = notify_char.RemoveValueChanged(notify_token);
                let _ = service.Close();
                cleanup_dev_and_session();
                return Err(TransportError::GattStatus(status_name(cccd_status)));
            }

            if !tx_slot.lock().is_ok_and(|g| g.is_some()) {
                if let Ok(op) = notify_char.WriteClientCharacteristicConfigurationDescriptorAsync(
                    GattClientCharacteristicConfigurationDescriptorValue::None,
                ) {
                    let _ = await_op_with_timeout(&op, CCCD_CLOSE_TIMEOUT);
                }
                let _ = notify_char.RemoveValueChanged(notify_token);
                let _ = service.Close();
                cleanup_dev_and_session();
                return Err(TransportError::Closed);
            }

            let write_option = write_char.CharacteristicProperties().ok().map_or(
                GattWriteOption::WriteWithResponse,
                |props| {
                    if (props & GattCharacteristicProperties::Write).0 != 0 {
                        GattWriteOption::WriteWithResponse
                    } else if (props & GattCharacteristicProperties::WriteWithoutResponse).0 != 0 {
                        GattWriteOption::WriteWithoutResponse
                    } else {
                        GattWriteOption::WriteWithResponse
                    }
                },
            );

            Ok((
                Self {
                    device,
                    conn_token,
                    session,
                    pdu_token,
                    sess_status_token,
                    service,
                    write_char,
                    notify_char,
                    notify_token,
                    incoming_tx: tx_slot,
                    max_pdu,
                    write_option,
                    closed: false,
                },
                initial_max_pdu,
            ))
        }

        pub fn write_with_timeout(
            &self,
            data: &[u8],
            timeout: Duration,
        ) -> Result<(), TransportError> {
            let deadline = Instant::now() + timeout;
            let chunk_limit = usize::from(self.max_pdu.load(Ordering::Relaxed))
                .saturating_sub(3)
                .max(20);
            let mut chunks = data.chunks(chunk_limit).enumerate().peekable();
            let poison_on_partial = |chunk_idx: usize| {
                if chunk_idx > 0
                    && let Ok(mut guard) = self.incoming_tx.lock()
                {
                    let _ = guard.take();
                }
            };
            while let Some((chunk_idx, chunk)) = chunks.next() {
                if self.is_closed() {
                    return Err(TransportError::Closed);
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    poison_on_partial(chunk_idx);
                    return Err(TransportError::Timeout(
                        u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                    ));
                }
                let writer = DataWriter::new().map_err(|e| {
                    poison_on_partial(chunk_idx);
                    TransportError::Platform(e.to_string())
                })?;
                writer.WriteBytes(chunk).map_err(|e| {
                    poison_on_partial(chunk_idx);
                    TransportError::Platform(e.to_string())
                })?;
                let buffer = writer.DetachBuffer().map_err(|e| {
                    poison_on_partial(chunk_idx);
                    TransportError::Platform(e.to_string())
                })?;
                let op = self
                    .write_char
                    .WriteValueWithResultAndOptionAsync(&buffer, self.write_option)
                    .map_err(|e| {
                        poison_on_partial(chunk_idx);
                        TransportError::Platform(e.to_string())
                    })?;
                let result = await_op_with_timeout(&op, remaining)
                    .inspect_err(|_| poison_on_partial(chunk_idx))?;
                let status = result.Status().map_err(|e| {
                    poison_on_partial(chunk_idx);
                    TransportError::Platform(e.to_string())
                })?;
                if status != GattCommunicationStatus::Success {
                    poison_on_partial(chunk_idx);
                    return Err(TransportError::GattStatus(status_name(status)));
                }
                // APK `Lua/c.a` sleeps 7 ms between consecutive GATT write chunks; required on
                // `WriteWithoutResponse` where WinRT queues locally without peer ACK.
                if self.write_option == GattWriteOption::WriteWithoutResponse
                    && chunks.peek().is_some()
                    && !self.is_closed()
                {
                    let pace = Duration::from_millis(7);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining > pace {
                        std::thread::sleep(pace);
                    }
                }
            }
            Ok(())
        }

        fn close_inner(&mut self) {
            if self.closed {
                return;
            }
            self.closed = true;
            let was_open = self
                .incoming_tx
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
                .is_some();
            let link_connected = was_open
                && self.device.ConnectionStatus().ok()
                    != Some(BluetoothConnectionStatus::Disconnected);
            // Best-effort CCCD disable when still connected so the peripheral stops pushing notifications.
            if link_connected
                && let Ok(op) = self
                    .notify_char
                    .WriteClientCharacteristicConfigurationDescriptorAsync(
                        GattClientCharacteristicConfigurationDescriptorValue::None,
                    )
            {
                let _ = await_op_with_timeout(&op, CCCD_CLOSE_TIMEOUT);
            }
            let _ = self.notify_char.RemoveValueChanged(self.notify_token);
            let _ = self.service.Close();
            if let Some(session) = self.session.take() {
                if let Some(tok) = self.pdu_token.take() {
                    let _ = session.RemoveMaxPduSizeChanged(tok);
                }
                if let Some(tok) = self.sess_status_token.take() {
                    let _ = session.RemoveSessionStatusChanged(tok);
                }
                let _ = session.Close();
            }
            if let Some(tok) = self.conn_token.take() {
                let _ = self.device.RemoveConnectionStatusChanged(tok);
            }
            let _ = self.device.Close();
        }

        pub fn is_closed(&self) -> bool {
            self.closed || self.incoming_tx.lock().map_or(true, |g| g.is_none())
        }

        pub fn close(mut self) {
            self.close_inner();
        }
    }

    impl Drop for WinBleGatt {
        fn drop(&mut self) {
            self.close_inner();
        }
    }

    fn discover_control_service(
        device: &BluetoothLEDevice,
        target_guid: GUID,
        deadline: Instant,
    ) -> Result<GattDeviceService, TransportError> {
        let svc_op = device
            .GetGattServicesForUuidWithCacheModeAsync(target_guid, BluetoothCacheMode::Uncached)
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let svc_res = await_op_with_timeout(&svc_op, step_timeout(deadline)?)?;

        let status = svc_res
            .Status()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        if status != GattCommunicationStatus::Success {
            return Err(TransportError::GattStatus(status_name(status)));
        }

        let services = svc_res
            .Services()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let size = services.Size().unwrap_or(0);
        if size > 0 {
            let selected = services.GetAt(0);
            for idx in 1..size {
                if let Ok(extra) = services.GetAt(idx) {
                    let _ = extra.Close();
                }
            }
            return selected.map_err(|e| TransportError::Platform(e.to_string()));
        }

        let all_op = device
            .GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let all_res = await_op_with_timeout(&all_op, step_timeout(deadline)?)?;
        let all_status = all_res
            .Status()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        if all_status != GattCommunicationStatus::Success {
            return Err(TransportError::GattStatus(status_name(all_status)));
        }

        let all_services = all_res
            .Services()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let mut seen = Vec::new();
        let mut matched: Option<GattDeviceService> = None;
        for svc in all_services {
            if matched.is_none()
                && let Ok(uuid) = svc.Uuid()
            {
                if uuid == target_guid {
                    matched = Some(svc);
                    continue;
                }
                seen.push(crate::format_guid(uuid));
            }
            let _ = svc.Close();
        }
        if let Some(svc) = matched {
            return Ok(svc);
        }

        let detail = if seen.is_empty() {
            "no GATT services exposed".to_string()
        } else {
            format!("exposed services: {}", seen.join(", "))
        };
        Err(TransportError::ControlServiceNotFound(detail))
    }

    fn find_pair(
        service: &GattDeviceService,
        write_uuid: u128,
        notify_uuid: u128,
        deadline: Instant,
    ) -> Result<(GattCharacteristic, GattCharacteristic), TransportError> {
        let w_op = service
            .GetCharacteristicsForUuidWithCacheModeAsync(
                GUID::from_u128(write_uuid),
                BluetoothCacheMode::Uncached,
            )
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let w_res = await_op_with_timeout(&w_op, step_timeout(deadline)?)?;
        let w_status = w_res
            .Status()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        if w_status != GattCommunicationStatus::Success {
            return Err(TransportError::GattStatus(status_name(w_status)));
        }

        let n_op = service
            .GetCharacteristicsForUuidWithCacheModeAsync(
                GUID::from_u128(notify_uuid),
                BluetoothCacheMode::Uncached,
            )
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let n_res = await_op_with_timeout(&n_op, step_timeout(deadline)?)?;
        let n_status = n_res
            .Status()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        if n_status != GattCommunicationStatus::Success {
            return Err(TransportError::GattStatus(status_name(n_status)));
        }

        let w_list = w_res
            .Characteristics()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        let n_list = n_res
            .Characteristics()
            .map_err(|e| TransportError::Platform(e.to_string()))?;
        if w_list.Size().unwrap_or(0) == 0 || n_list.Size().unwrap_or(0) == 0 {
            return Err(TransportError::ControlServiceNotFound(
                "0xAF00 found but requested write/notify characteristic pair is missing"
                    .to_string(),
            ));
        }

        Ok((
            w_list
                .GetAt(0)
                .map_err(|e| TransportError::Platform(e.to_string()))?,
            n_list
                .GetAt(0)
                .map_err(|e| TransportError::Platform(e.to_string()))?,
        ))
    }
}
