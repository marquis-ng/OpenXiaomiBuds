//! Windows Bluetooth transport layer and authenticated RCSP session controller.
//!
//! Transport preference:
//! - Primary: BLE GATT (`0000AF00`, `AF07`/`AF08` fallback `AF05`/`AF06`) with raw auth.
//! - Fallback: Classic RFCOMM/SPP (`0xFD2D` → Xiaomi SPP → standard SPP) with `0x50`/`0x51` auth.
//! - Passive discovery: BLE Fast Connect advertisement watcher (`Passive` mode, AD sections `0x16` and `0xFF`).

pub mod ble_adv;
pub mod ble_gatt;
pub mod conn_watch;
pub mod session;
pub mod spp_rfcomm;
#[cfg(windows)]
pub(crate) mod winrt_async;

use buds_protocol::ProtocolError;
use buds_protocol::advert::FastConnectAdvert;
use buds_protocol::models::{BatterySnapshot, NoiseMode, TargetInfo};
use thiserror::Error;

/// Active transport kind for a control session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    BleGatt,
    SppRfcomm,
}

/// Result of enumerating paired Windows Bluetooth devices across BLE and Classic BR/EDR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedDeviceScan {
    pub devices: Vec<PairedDevice>,
    /// `true` when paired BLE enumeration succeeded.
    pub ble_ok: bool,
    /// `true` when paired Classic BR/EDR enumeration succeeded.
    pub classic_ok: bool,
}

/// Summary of a discovered or paired Windows Bluetooth device (BLE and/or Classic BR/EDR).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedDevice {
    /// Stable UI key (BLE device ID if present, otherwise Classic device ID).
    pub id: String,
    pub name: String,
    /// Windows `BluetoothLEDevice` ID when paired over BLE.
    pub ble_id: Option<String>,
    pub ble_address: Option<u64>,
    pub edr_address: Option<u64>,
    /// Windows `System.Devices.Aep.ContainerId` GUID (as big-endian `u128`) for matching audio endpoints.
    pub container_id: Option<u128>,
    /// Whether Windows currently reports the BLE endpoint as connected.
    pub ble_connected: bool,
    /// Whether Windows currently reports the Classic BR/EDR endpoint as connected.
    pub edr_connected: bool,
    /// Whether Windows currently reports either the BLE or Classic endpoint as connected.
    pub is_connected: bool,
}

impl PairedDevice {
    /// Updates the OS connection state for a single Bluetooth transport and recomputes `is_connected`.
    pub fn set_endpoint_connected(&mut self, transport: TransportKind, connected: bool) {
        match transport {
            TransportKind::BleGatt => self.ble_connected = connected,
            TransportKind::SppRfcomm => self.edr_connected = connected,
        }
        self.is_connected = self.ble_connected || self.edr_connected;
    }
}

/// Cached Windows `AssociationEndpoint` metadata used to strictly filter out non-earbud
/// Bluetooth devices (mice, keyboards, controllers, phones, printers, etc.).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceFilterMeta {
    pub name: String,
    pub model_name: Option<String>,
    pub manufacturer: Option<String>,
    pub cod_major: Option<u16>,
    pub cod_services_audio: Option<bool>,
    pub ble_appearance: Option<u16>,
    pub ble_appearance_category: Option<u16>,
    pub aep_categories: Vec<String>,
}

/// Known Xiaomi / Redmi / POCO TWS earbud name and model substrings (ASCII lowercase).
const XIAOMI_EARBUD_TOKENS: &[&str] = &[
    "redmi buds",
    "redmi airdots",
    "xiaomi buds",
    "xiaomi earbuds",
    "mi true wireless",
    "mi air",
    "poco buds",
    "flipbuds",
    "openwear",
    "airdots",
];

/// Returns `true` if the Bluetooth endpoint is NOT a known non-audio/HID peripheral
/// (mice, keyboards, phones, PCs, printers, displays, imaging).
pub fn passes_non_hid_filter(meta: &DeviceFilterMeta) -> bool {
    // Layer 1: Hard-exclude non-audio device classes and HID peripherals.
    // Bluetooth SIG Major Device Class:
    //   1 = Computer, 2 = Phone, 3 = LAN, 5 = Peripheral (mice/keyboards/gamepads),
    //   6 = Imaging (printers/scanners), 8 = Toy, 9 = Health.
    if let Some(major) = meta.cod_major
        && matches!(major, 1 | 2 | 3 | 5 | 6 | 8 | 9)
    {
        return false;
    }

    // GATT Appearance Category 15 (0x000F) = Human Interface Device (HID).
    if meta.ble_appearance_category == Some(0x000F) {
        return false;
    }

    // GATT Appearance 0x03C0..=0x03CF = Generic HID, Keyboard (0x03C1), Mouse (0x03C2),
    // Joystick (0x03C3), Gamepad (0x03C4), etc.
    if let Some(app) = meta.ble_appearance
        && (0x03C0..=0x03CF).contains(&app)
    {
        return false;
    }

    // Windows AEP Categories for input, compute, phone, printer, display, or imaging devices.
    for cat in &meta.aep_categories {
        let lower = cat.to_ascii_lowercase();
        if lower.starts_with("input.")
            || lower.starts_with("computer")
            || lower.starts_with("phone")
            || lower.starts_with("printfax.")
            || lower.starts_with("display.")
            || lower.starts_with("imaging.")
        {
            return false;
        }
    }

    true
}

/// Returns `true` only when a paired Bluetooth endpoint passes hard non-audio exclusions
/// (rejecting mice, keyboards, HID peripherals, phones, PCs, printers, etc.) AND positively
/// identifies as a Xiaomi, Redmi, or POCO earbud device.
pub fn is_xiaomi_earbud_candidate(meta: &DeviceFilterMeta) -> bool {
    if !passes_non_hid_filter(meta) {
        return false;
    }

    // Layer 2: Positive Xiaomi / Redmi / POCO earbud match.
    let name_lower = meta.name.to_ascii_lowercase();
    let model_lower = meta
        .model_name
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if XIAOMI_EARBUD_TOKENS
        .iter()
        .any(|tok| name_lower.contains(tok) || model_lower.contains(tok))
    {
        return true;
    }

    // Manufacturer == Xiaomi combined with an explicit audio/wearable-audio indicator.
    let is_xiaomi_mfr = meta
        .manufacturer
        .as_deref()
        .is_some_and(|m| m.to_ascii_lowercase().contains("xiaomi"));
    if is_xiaomi_mfr {
        let is_audio = meta.cod_major == Some(4)
            || meta.cod_services_audio == Some(true)
            || meta.ble_appearance_category == Some(0x0025)
            || meta
                .aep_categories
                .iter()
                .any(|c| c.to_ascii_lowercase().starts_with("audio."));
        if is_audio {
            return true;
        }
    }

    false
}

/// Passive Xiaomi Fast Connect (`0xFD2D` or `0xFF`) advertisement event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdvertEvent {
    pub ble_address: u64,
    pub rssi_dbm: i16,
    pub advert: FastConnectAdvert,
}

/// High-level events pushed from [`session::BudsSession`] to the `WinUI` 3 layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    Connected {
        transport: TransportKind,
        info: TargetInfo,
    },
    BatteryUpdated(BatterySnapshot),
    NoiseModeUpdated(NoiseMode),
    ConfigNotified {
        config_id: u16,
        value: Vec<u8>,
    },
}

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("Windows Bluetooth APIs are only available on Windows")]
    UnsupportedPlatform,

    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    #[error("write refused: config 0x{0:04X} has not been read successfully on this device")]
    ConfigNotVerifiedByRead(u16),

    #[error("GATT service 0xAF00 or control characteristics not found ({0})")]
    ControlServiceNotFound(String),

    #[error("BLE and Classic SPP both failed — BLE: {ble} | SPP: {spp}")]
    AllTransportsFailed { ble: String, spp: String },

    #[error("GATT operation failed with status: {0}")]
    GattStatus(String),

    #[error("device rejected command with RCSP status 0x{status:02X}")]
    RcspStatus { status: u8, params: Vec<u8> },

    #[error("operation timed out after {0} ms")]
    Timeout(u64),

    #[error("transport closed")]
    Closed,

    #[error("platform error: {0}")]
    Platform(String),
}

/// Formats a 48-bit Bluetooth address (`u64`) as `AA:BB:CC:DD:EE:FF`.
pub fn format_mac(addr: u64) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF
    )
}

/// Extracts the remote 48-bit Bluetooth MAC address from a Windows `DeviceInformation.Id`
/// (e.g. `BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff-11:22:33:44:55:66` or `Bluetooth#Bluetooth...-11:22:33:44:55:66`).
pub fn parse_mac_from_device_id(device_id: &str) -> Option<u64> {
    let (_, tail) = device_id.rsplit_once('-')?;
    let trimmed = tail.trim();
    let is_valid_mac = (trimmed.len() == 12 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
        || (trimmed.len() == 17
            && trimmed.split(':').enumerate().all(|(i, part)| {
                i < 6 && part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit())
            })
            && trimmed.split(':').count() == 6);
    if !is_valid_mac {
        return None;
    }
    let hex: String = trimmed.chars().filter(char::is_ascii_hexdigit).collect();
    u64::from_str_radix(&hex, 16).ok()
}

/// Formats a Bluetooth `WinRT` `GUID`, collapsing standard 16-bit Bluetooth Base UUIDs to `0xXXXX`.
#[cfg(windows)]
pub(crate) fn format_guid(g: windows_core::GUID) -> String {
    if g.data2 == 0x0000
        && g.data3 == 0x1000
        && g.data4 == [0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB]
    {
        format!("0x{:04X}", g.data1)
    } else {
        format!("{g:?}")
    }
}

/// Waits up to `timeout` for `exited` to become `true` before joining `handle`, avoiding
/// unbounded hangs during shutdown if a `WinRT` `Stop()` call stalls on a Bluetooth driver.
#[cfg(windows)]
pub(crate) fn join_with_timeout(
    handle: std::thread::JoinHandle<()>,
    exited: &(std::sync::Mutex<bool>, std::sync::Condvar),
    timeout: std::time::Duration,
) {
    let (lock, cvar) = exited;
    let is_exited = if let Ok(mut guard) = lock.lock() {
        let deadline = std::time::Instant::now() + timeout;
        while !*guard {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            match cvar.wait_timeout(guard, rem) {
                Ok((g, _)) => guard = g,
                Err(e) => guard = e.into_inner().0,
            }
        }
        *guard
    } else {
        false
    };
    if is_exited {
        let _ = handle.join();
    } else {
        tracing::warn!("background transport thread did not exit within timeout; detaching");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_ble_and_classic_device_ids() {
        let ble = "BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff-11:22:33:44:55:66";
        assert_eq!(parse_mac_from_device_id(ble), Some(0x1122_3344_5566));
        assert_eq!(format_mac(0x1122_3344_5566), "11:22:33:44:55:66");

        let classic = "Bluetooth#Bluetoothaa:bb:cc:dd:ee:ff-A0:B1:C2:D3:E4:F5";
        assert_eq!(parse_mac_from_device_id(classic), Some(0xA0B1_C2D3_E4F5));

        let adapter_only = "BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff";
        assert_eq!(parse_mac_from_device_id(adapter_only), None);

        // Edge cases: colon-less 12-hex, invalid hex, wrong colon count, whitespace.
        assert_eq!(
            parse_mac_from_device_id("Bluetooth#adapter-  112233445566  "),
            Some(0x1122_3344_5566)
        );
        assert_eq!(
            parse_mac_from_device_id("Bluetooth#a-GG:22:33:44:55:66"),
            None
        );
        assert_eq!(parse_mac_from_device_id("Bluetooth#a-11:22:33:44:55"), None);
        assert_eq!(
            parse_mac_from_device_id("Bluetooth#a-11:22:33:44:55:66:77"),
            None
        );
    }

    #[test]
    fn paired_device_endpoint_connected_transitions() {
        let mut dev = PairedDevice {
            id: "dev-1".into(),
            name: "Redmi Buds 8 Pro".into(),
            ble_id: Some("ble".into()),
            ble_address: Some(0x1122_3344_5566),
            edr_address: Some(0x1122_3344_5566),
            container_id: None,
            is_connected: false,
            ble_connected: false,
            edr_connected: false,
        };
        dev.set_endpoint_connected(TransportKind::BleGatt, true);
        assert!(dev.ble_connected && !dev.edr_connected && dev.is_connected);
        dev.set_endpoint_connected(TransportKind::SppRfcomm, true);
        assert!(dev.ble_connected && dev.edr_connected && dev.is_connected);
        dev.set_endpoint_connected(TransportKind::BleGatt, false);
        assert!(!dev.ble_connected && dev.edr_connected && dev.is_connected);
        dev.set_endpoint_connected(TransportKind::SppRfcomm, false);
        assert!(!dev.ble_connected && !dev.edr_connected && !dev.is_connected);
    }

    #[test]
    fn filters_out_bt_mice_keyboards_phones_and_non_xiaomi_audio() {
        let mouse = DeviceFilterMeta {
            name: "MX Master 3S".to_string(),
            cod_major: Some(5),
            ble_appearance: Some(0x03C2),
            ble_appearance_category: Some(0x000F),
            aep_categories: vec!["Input.Mouse".to_string()],
            ..DeviceFilterMeta::default()
        };
        assert!(!is_xiaomi_earbud_candidate(&mouse));

        let xiaomi_phone = DeviceFilterMeta {
            name: "Xiaomi 15 Ultra".to_string(),
            manufacturer: Some("Xiaomi".to_string()),
            cod_major: Some(2),
            aep_categories: vec!["Phone".to_string()],
            ..DeviceFilterMeta::default()
        };
        assert!(!is_xiaomi_earbud_candidate(&xiaomi_phone));

        let sony_headphones = DeviceFilterMeta {
            name: "WH-1000XM5".to_string(),
            cod_major: Some(4),
            cod_services_audio: Some(true),
            aep_categories: vec!["Audio.Headphone".to_string()],
            ..DeviceFilterMeta::default()
        };
        assert!(!is_xiaomi_earbud_candidate(&sony_headphones));

        let redmi_classic = DeviceFilterMeta {
            name: "Redmi Buds 8 Pro".to_string(),
            cod_major: Some(4),
            cod_services_audio: Some(true),
            aep_categories: vec!["Audio.Headphone".to_string()],
            ..DeviceFilterMeta::default()
        };
        assert!(is_xiaomi_earbud_candidate(&redmi_classic));

        let redmi_ble_no_cod = DeviceFilterMeta {
            name: "Redmi Buds 8 Pro".to_string(),
            ..DeviceFilterMeta::default()
        };
        assert!(is_xiaomi_earbud_candidate(&redmi_ble_no_cod));

        let xiaomi_mfr_audio = DeviceFilterMeta {
            name: "Custom Earbuds".to_string(),
            manufacturer: Some("Xiaomi Communications".to_string()),
            cod_major: Some(4),
            ..DeviceFilterMeta::default()
        };
        assert!(is_xiaomi_earbud_candidate(&xiaomi_mfr_audio));
    }
}
