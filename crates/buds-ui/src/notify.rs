//! Event-driven per-bud and charging-case low-battery Windows Toast notifications.
//!
//! Follows Apple `AirPods` (`20%` / `10%` / `5%` descending tiers) and Google Fast Pair
//! (re-reminding on later reconnects with a cooldown, replacing stale notifications in place
//! via per-device toast `Tag`) while holding zero persistent `MiWear` sessions in the background.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buds_protocol::models::{BatteryCell, BatterySnapshot};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows_core::{HSTRING, IInspectable};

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

/// Cooldown after a failed Windows Toast call before retrying on subsequent battery updates.
const TOAST_ERROR_BACKOFF: Duration = Duration::from_secs(60);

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
    last_error_at: Option<Instant>,
}

/// Tracks per-device, per-slot descending low-battery tiers (`20%` -> `10%` -> `5%`) and
/// reconnect-reminder cooldowns.
#[derive(Debug, Default)]
pub struct LowBatteryTracker {
    devices: HashMap<String, DeviceAlertState>,
    /// Keeps the latest live `ToastNotification` per device alive so its `WinRT` `Activated`
    /// callback remains wired while the notification is visible or in Notification Center.
    active_toasts: HashMap<String, ToastNotification>,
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
    ///
    /// `resolve_device_image` is invoked lazily **only** when a notification will actually be sent,
    /// avoiding disk I/O or WIC transcoding on routine battery updates.
    pub fn evaluate<F>(
        &mut self,
        device_key: &str,
        device_name: &str,
        battery: BatterySnapshot,
        icon_path: Option<&str>,
        on_activate: Option<Arc<dyn Fn() + Send + Sync>>,
        resolve_device_image: F,
    ) where
        F: FnOnce() -> Option<std::path::PathBuf>,
    {
        let entry = self.devices.entry(device_key.to_string()).or_default();
        let mut next = *entry;
        let mut newly_low: Vec<(&'static str, &'static str, u8)> = Vec::new();

        if let Some(pct) = check_slot(battery.left, &mut next.left_tier) {
            newly_low.push(("Left earphone", "Left", pct));
        }
        if let Some(pct) = check_slot(battery.right, &mut next.right_tier) {
            newly_low.push(("Right earphone", "Right", pct));
        }
        if let Some(pct) = check_slot(battery.case, &mut next.case_tier) {
            newly_low.push(("Charging case", "Case", pct));
        }

        if newly_low.is_empty() {
            // Still commit tier resets (e.g., charging or recharged above reset threshold).
            entry.left_tier = next.left_tier;
            entry.right_tier = next.right_tier;
            entry.case_tier = next.case_tier;
            return;
        }

        if entry
            .last_error_at
            .is_some_and(|t| t.elapsed() < TOAST_ERROR_BACKOFF)
        {
            if next.left_tier < entry.left_tier {
                entry.left_tier = next.left_tier;
            }
            if next.right_tier < entry.right_tier {
                entry.right_tier = next.right_tier;
            }
            if next.case_tier < entry.case_tier {
                entry.case_tier = next.case_tier;
            }
            return;
        }

        let body = format_low_battery_body(&newly_low);
        let tag = device_toast_tag(device_key);
        let device_image = resolve_device_image();
        let device_image_path = device_image.as_ref().and_then(|p| p.to_str());
        match show_toast(
            device_name,
            &body,
            icon_path,
            device_image_path,
            Some((LOW_BATTERY_TOAST_GROUP, &tag)),
            on_activate,
        ) {
            Ok(toast) => {
                next.last_notified_at = Some(Instant::now());
                next.last_error_at = None;
                *entry = next;
                self.active_toasts.insert(device_key.to_string(), toast);
            }
            Err(err) => {
                tracing::debug!(%err, "low-battery toast notification failed");
                entry.last_error_at = Some(Instant::now());
                // Still commit any unrelated slot tier resets (e.g., charging/recharged).
                if next.left_tier < entry.left_tier {
                    entry.left_tier = next.left_tier;
                }
                if next.right_tier < entry.right_tier {
                    entry.right_tier = next.right_tier;
                }
                if next.case_tier < entry.case_tier {
                    entry.case_tier = next.case_tier;
                }
            }
        }
    }

    pub fn clear(&mut self) {
        self.devices.clear();
        self.active_toasts.clear();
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
    let any_critical = items.iter().any(|(_, _, p)| *p <= CRITICAL_BATTERY_PERCENT);
    let level = if any_critical {
        "critically low"
    } else {
        "low"
    };
    match items {
        [(full, _, pct)] => format!("{full} is {level} ({pct}%)"),
        [(_, short1, p1), (_, short2, p2)] => {
            format!("{short1} ({p1}%) and {short2} ({p2}%) are {level}")
        }
        [(_, short1, p1), (_, short2, p2), (_, short3, p3), ..] => {
            format!("{short1} {p1}%, {short2} {p2}%, {short3} {p3}% {level}")
        }
        [] => String::new(),
    }
}

/// Deterministic 16-character hex tag per device (fits all Windows 10/11 `ToastNotification::SetTag` limits).
fn device_toast_tag(device_key: &str) -> String {
    format!("{:016x}", crate::cloud::fnv1a_64(device_key.as_bytes()))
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
            c if matches!(c as u32, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F) => {}
            other => out.push(other),
        }
    }
    out
}

fn file_uri_from_path(path: &str) -> String {
    if path.starts_with("file:///") || path.starts_with("file://") {
        return path.to_string();
    }
    let (prefix, raw_rest) = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        ("file://", unc)
    } else if let Some(ext) = path.strip_prefix(r"\\?\") {
        ("file:///", ext)
    } else if let Some(unc) = path.strip_prefix(r"\\") {
        ("file://", unc)
    } else {
        ("file:///", path.strip_prefix('/').unwrap_or(path))
    };
    let normalized = raw_rest.replace('\\', "/");
    let mut encoded = String::with_capacity(prefix.len() + normalized.len());
    encoded.push_str(prefix);
    for ch in normalized.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '#' => encoded.push_str("%23"),
            '?' => encoded.push_str("%3F"),
            ' ' => encoded.push_str("%20"),
            other => encoded.push(other),
        }
    }
    encoded
}

/// Self-registers `HKCU\Software\Classes\AppUserModelId\OpenXiaomiBuds.App`
/// so unpackaged / portable / `cargo run` builds can deliver Windows Toast notifications without
/// requiring an installed Start Menu shortcut.
fn ensure_aumid_registered(icon_path: Option<&str>) {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows_core::w;

    // Tracks `(display_name_written, icon_uri_written)` so transient registry failures can retry
    // and `IconUri` can be populated later if the first call passed `None`.
    static REGISTERED: Mutex<(bool, bool)> = Mutex::new((false, false));

    let mut state = REGISTERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.0 && (icon_path.is_none() || state.1) {
        return;
    }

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

    let write_reg_sz = |name: windows_core::PCWSTR, value: &str| -> bool {
        let utf16: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = utf16.len() * std::mem::size_of::<u16>();
        // SAFETY: `utf16` is NUL-terminated and outlives `RegSetValueExW`.
        let bytes = unsafe { std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), byte_len) };
        // SAFETY: `key` is open with `KEY_SET_VALUE`.
        unsafe { RegSetValueExW(key, name, Some(0), REG_SZ, Some(bytes)) == ERROR_SUCCESS }
    };

    if !state.0 && write_reg_sz(w!("DisplayName"), "OpenXiaomiBuds") {
        state.0 = true;
    }
    if !state.1
        && let Some(icon) = icon_path
        && write_reg_sz(w!("IconUri"), icon)
    {
        state.1 = true;
    }

    // SAFETY: `key` was opened by `RegCreateKeyExW` and is closed once here.
    unsafe {
        let _ = RegCloseKey(key);
    }
}

fn show_toast(
    title: &str,
    body: &str,
    icon_path: Option<&str>,
    logo_override_path: Option<&str>,
    group_and_tag: Option<(&str, &str)>,
    on_activate: Option<Arc<dyn Fn() + Send + Sync>>,
) -> windows_core::Result<ToastNotification> {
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
    if let Some(callback) = on_activate {
        let handler =
            TypedEventHandler::<ToastNotification, IInspectable>::new(move |_sender, _args| {
                callback();
                Ok(())
            });
        let _ = toast.Activated(&handler);
    }
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))?;
    notifier.Show(&toast)?;
    Ok(toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_tier_boundaries_and_check_slot_hysteresis() {
        assert_eq!(AlertTier::for_percent(0), AlertTier::VeryLow);
        assert_eq!(AlertTier::for_percent(5), AlertTier::VeryLow);
        assert_eq!(AlertTier::for_percent(6), AlertTier::Critical);
        assert_eq!(AlertTier::for_percent(10), AlertTier::Critical);
        assert_eq!(AlertTier::for_percent(11), AlertTier::Low);
        assert_eq!(AlertTier::for_percent(20), AlertTier::Low);
        assert_eq!(AlertTier::for_percent(21), AlertTier::None);
        assert_eq!(AlertTier::for_percent(100), AlertTier::None);

        let mut tier = AlertTier::None;
        // Crossing 20% triggers once.
        assert_eq!(
            check_slot(
                BatteryCell {
                    percent: Some(20),
                    charging: Some(false)
                },
                &mut tier
            ),
            Some(20)
        );
        assert_eq!(tier, AlertTier::Low);
        // Same tier doesn't re-trigger.
        assert_eq!(
            check_slot(
                BatteryCell {
                    percent: Some(15),
                    charging: Some(false)
                },
                &mut tier
            ),
            None
        );
        // Dropping to 10% triggers stricter tier.
        assert_eq!(
            check_slot(
                BatteryCell {
                    percent: Some(10),
                    charging: Some(false)
                },
                &mut tier
            ),
            Some(10)
        );
        assert_eq!(tier, AlertTier::Critical);
        // Rising to 24% stays below reset hysteresis (25%).
        assert_eq!(
            check_slot(
                BatteryCell {
                    percent: Some(24),
                    charging: Some(false)
                },
                &mut tier
            ),
            None
        );
        assert_eq!(tier, AlertTier::Critical);
        // Charging resets tier to None.
        assert_eq!(
            check_slot(
                BatteryCell {
                    percent: Some(10),
                    charging: Some(true)
                },
                &mut tier
            ),
            None
        );
        assert_eq!(tier, AlertTier::None);
        // Recharging to >= 25% also resets tier.
        tier = AlertTier::VeryLow;
        assert_eq!(
            check_slot(
                BatteryCell {
                    percent: Some(25),
                    charging: Some(false)
                },
                &mut tier
            ),
            None
        );
        assert_eq!(tier, AlertTier::None);
    }

    #[test]
    fn format_low_battery_body_and_xml_and_uri_helpers() {
        assert_eq!(format_low_battery_body(&[]), "");
        assert_eq!(
            format_low_battery_body(&[("Left earphone", "Left", 20)]),
            "Left earphone is low (20%)"
        );
        assert_eq!(
            format_low_battery_body(&[("Left earphone", "Left", 10)]),
            "Left earphone is critically low (10%)"
        );
        assert_eq!(
            format_low_battery_body(&[
                ("Left earphone", "Left", 20),
                ("Right earphone", "Right", 15),
            ]),
            "Left (20%) and Right (15%) are low"
        );
        assert_eq!(
            format_low_battery_body(&[
                ("Left earphone", "Left", 20),
                ("Right earphone", "Right", 5),
            ]),
            "Left (20%) and Right (5%) are critically low"
        );
        assert_eq!(
            format_low_battery_body(&[
                ("Left earphone", "Left", 10),
                ("Right earphone", "Right", 20),
                ("Charging case", "Case", 15),
            ]),
            "Left 10%, Right 20%, Case 15% critically low"
        );

        assert_eq!(
            escape_xml("A & <B> \"C\" 'D'\x07"),
            "A &amp; &lt;B&gt; &quot;C&quot; &apos;D&apos;"
        );
        assert_eq!(device_toast_tag("dev-1").len(), 16);
        assert_eq!(
            file_uri_from_path(r"C:\Users\My User\a#b?c.png"),
            "file:///C:/Users/My%20User/a%23b%3Fc.png"
        );
        assert_eq!(
            file_uri_from_path(r"\\?\C:\foo\bar.png"),
            "file:///C:/foo/bar.png"
        );
    }

    #[test]
    fn evaluate_skips_image_resolver_when_battery_is_healthy() {
        // Regression for B2: image resolver must NOT run when no slot crossed a low-battery threshold.
        let mut tracker = LowBatteryTracker::default();
        let mut resolved = false;
        let healthy = BatterySnapshot {
            left: BatteryCell {
                percent: Some(80),
                charging: Some(false),
            },
            right: BatteryCell {
                percent: Some(85),
                charging: Some(false),
            },
            case: BatteryCell {
                percent: Some(90),
                charging: Some(false),
            },
        };
        tracker.evaluate("dev-1", "Buds", healthy, None, None, || {
            resolved = true;
            None
        });
        assert!(!resolved);
    }
}
