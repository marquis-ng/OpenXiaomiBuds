//! Event-driven per-bud and charging-case low-battery Windows Toast notifications.
//!
//! Follows Apple `AirPods` (`20%` / `10%` / `5%` descending tiers) and Google Fast Pair
//! (re-reminding on later reconnects with a cooldown, replacing stale notifications in place
//! via per-device toast `Tag`) while holding zero persistent `MiWear` sessions in the background.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use buds_protocol::models::{BatteryCell, BatterySnapshot};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows_core::HSTRING;

/// Shared low-battery warning threshold (percent), matching the red battery bar in `views/hero.rs`.
pub const LOW_BATTERY_PERCENT: u8 = 20;

/// Second-tier critical warning threshold (matches Apple `AirPods` `10%` alert).
const CRITICAL_BATTERY_PERCENT: u8 = 10;

/// Final-tier very-low warning threshold (matches Apple `AirPods` `5%` alert).
const VERY_LOW_BATTERY_PERCENT: u8 = 5;

/// Hysteresis recovery threshold (percent) required before resetting a slot's alert tier.
const LOW_BATTERY_RESET_PERCENT: u8 = 25;

/// Minimum elapsed time before a Bluetooth reconnect may re-remind for an already-notified
/// low-battery slot (prevents spam when toggling the case lid rapidly, while reminding users
/// who haven't charged their earbuds later in the day).
const RECONNECT_REMIND_COOLDOWN: Duration = Duration::from_mins(30);

/// Matches `AppUserModelID` registered by the Inno Setup installer Start Menu shortcut and
/// self-registered under `HKCU\Software\Classes\AppUserModelId\OpenXiaomiBuds.App` for
/// portable / `cargo run` launches.
const APP_USER_MODEL_ID: &str = "OpenXiaomiBuds.App";

const LOW_BATTERY_TOAST_GROUP: &str = "low-battery";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum AlertTier {
    #[default]
    None = 0,
    Low = 1,      // <= 20%
    Critical = 2, // <= 10%
    VeryLow = 3,  // <= 5%
}

impl AlertTier {
    const fn for_percent(pct: u8) -> Self {
        if pct <= VERY_LOW_BATTERY_PERCENT {
            Self::VeryLow
        } else if pct <= CRITICAL_BATTERY_PERCENT {
            Self::Critical
        } else if pct <= LOW_BATTERY_PERCENT {
            Self::Low
        } else {
            Self::None
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DeviceAlertState {
    left_tier: AlertTier,
    right_tier: AlertTier,
    case_tier: AlertTier,
    last_notified_at: Option<Instant>,
}

/// Tracks per-device, per-slot descending low-battery tiers (`20%` -> `10%` -> `5%`) and
/// reconnect-reminder cooldowns.
#[derive(Debug, Default)]
pub struct LowBatteryTracker {
    devices: HashMap<String, DeviceAlertState>,
}

impl LowBatteryTracker {
    /// Called when Windows reports a paired earbud connecting over Bluetooth.
    /// If enough time has passed since the last alert, resets notified tiers so a still-low
    /// earbud or case can remind the user on the new session.
    pub fn on_device_reconnected(&mut self, device_key: &str) {
        if let Some(entry) = self.devices.get_mut(device_key)
            && entry
                .last_notified_at
                .is_some_and(|t| t.elapsed() >= RECONNECT_REMIND_COOLDOWN)
        {
            entry.left_tier = AlertTier::None;
            entry.right_tier = AlertTier::None;
            entry.case_tier = AlertTier::None;
        }
    }

    /// Evaluates a fresh `BatterySnapshot` for `device_key` and sends a single coalesced
    /// Windows Toast notification if any slot crossed into a stricter low-battery tier.
    pub fn evaluate(
        &mut self,
        device_key: &str,
        device_name: &str,
        battery: BatterySnapshot,
        icon_path: Option<&str>,
        device_image_path: Option<&str>,
    ) {
        let entry = self.devices.entry(device_key.to_string()).or_default();
        let mut newly_low: Vec<(&'static str, &'static str, u8)> = Vec::new();

        if let Some(pct) = check_slot(battery.left, &mut entry.left_tier) {
            newly_low.push(("Left earbud", "Left", pct));
        }
        if let Some(pct) = check_slot(battery.right, &mut entry.right_tier) {
            newly_low.push(("Right earbud", "Right", pct));
        }
        if let Some(pct) = check_slot(battery.case, &mut entry.case_tier) {
            newly_low.push(("Charging case", "Case", pct));
        }

        if newly_low.is_empty() {
            return;
        }

        entry.last_notified_at = Some(Instant::now());
        let body = format_low_battery_body(&newly_low);
        let tag = device_toast_tag(device_key);
        if let Err(err) = show_toast(
            device_name,
            &body,
            icon_path,
            device_image_path,
            Some((LOW_BATTERY_TOAST_GROUP, &tag)),
        ) {
            tracing::debug!(%err, "low-battery toast notification failed");
        }
    }

    pub fn clear(&mut self) {
        self.devices.clear();
    }
}

fn check_slot(cell: BatteryCell, current_tier: &mut AlertTier) -> Option<u8> {
    let pct = cell.percent?.min(100);
    let charging = cell.charging == Some(true);
    if charging || pct >= LOW_BATTERY_RESET_PERCENT {
        *current_tier = AlertTier::None;
        return None;
    }
    let next_tier = AlertTier::for_percent(pct);
    if next_tier > *current_tier {
        *current_tier = next_tier;
        return Some(pct);
    }
    None
}

/// Concise body text designed to fit comfortably on one collapsed line in Windows 11
/// Notification Center alongside a 48x48 `appLogoOverride` thumbnail.
fn format_low_battery_body(items: &[(&'static str, &'static str, u8)]) -> String {
    match items {
        [(full, _, pct)] => {
            if *pct <= CRITICAL_BATTERY_PERCENT {
                format!("{full} critically low ({pct}%)")
            } else {
                format!("{full} is low ({pct}%)")
            }
        }
        [(_, short1, p1), (_, short2, p2)] => {
            format!("{short1} ({p1}%) and {short2} ({p2}%) are low")
        }
        [(_, short1, p1), (_, short2, p2), (_, short3, p3), ..] => {
            format!("{short1} {p1}%, {short2} {p2}%, {short3} {p3}% low")
        }
        [] => String::new(),
    }
}

/// Deterministic 16-character hex tag per device (fits all Windows 10/11 `ToastNotification::SetTag` limits).
fn device_toast_tag(device_key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in device_key.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn file_uri_from_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if normalized.starts_with("file:///") {
        normalized
    } else if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

/// Self-registers `HKCU\Software\Classes\AppUserModelId\OpenXiaomiBuds.App` once per process
/// so unpackaged / portable / `cargo run` builds can deliver Windows Toast notifications without
/// requiring an installed Start Menu shortcut.
fn ensure_aumid_registered(icon_path: Option<&str>) {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
            RegCreateKeyExW, RegSetValueExW,
        };
        use windows_core::w;

        let mut key = HKEY::default();
        // SAFETY: Constant NUL-terminated subkey and valid output HKEY pointer.
        let err = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                w!(r"Software\Classes\AppUserModelId\OpenXiaomiBuds.App"),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &raw mut key,
                None,
            )
        };
        if err != ERROR_SUCCESS {
            return;
        }

        let write_reg_sz = |name: windows_core::PCWSTR, value: &str| {
            let utf16: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = utf16.len() * std::mem::size_of::<u16>();
            // SAFETY: `utf16` is NUL-terminated and outlives `RegSetValueExW`.
            let bytes =
                unsafe { std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), byte_len) };
            // SAFETY: `key` is open with `KEY_SET_VALUE`.
            unsafe {
                let _ = RegSetValueExW(key, name, Some(0), REG_SZ, Some(bytes));
            }
        };

        write_reg_sz(w!("DisplayName"), "OpenXiaomiBuds");
        if let Some(icon) = icon_path {
            write_reg_sz(w!("IconUri"), icon);
        }

        // SAFETY: `key` was opened by `RegCreateKeyExW` and is closed once here.
        unsafe {
            let _ = RegCloseKey(key);
        }
    });
}

fn show_toast(
    title: &str,
    body: &str,
    icon_path: Option<&str>,
    logo_override_path: Option<&str>,
    group_and_tag: Option<(&str, &str)>,
) -> windows_core::Result<()> {
    ensure_aumid_registered(icon_path);
    let logo_xml = logo_override_path.map_or_else(String::new, |path| {
        format!(
            "<image placement=\"appLogoOverride\" src=\"{}\"/>",
            escape_xml(&file_uri_from_path(path))
        )
    });
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\">{logo_xml}<text>{}</text><text>{}</text></binding></visual></toast>",
        escape_xml(title),
        escape_xml(body),
    );
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    if let Some((group, tag)) = group_and_tag {
        let _ = toast.SetGroup(&HSTRING::from(group));
        let _ = toast.SetTag(&HSTRING::from(tag));
    }
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))?;
    notifier.Show(&toast)
}
