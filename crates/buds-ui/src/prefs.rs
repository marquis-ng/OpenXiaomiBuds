//! Persisted desktop preferences (`%LOCALAPPDATA%\OpenXiaomiBuds\prefs.json`)
//! and Windows startup registry integration.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};

use crate::cloud::atomic_write;
use crate::state::app_data_dir;

/// Global keyboard shortcut binding (Win32 modifiers + virtual-key code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct ShortcutBinding {
    #[serde(default)]
    pub win: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
    /// Win32 Virtual-Key code (`VK_*`).
    #[serde(default)]
    pub vk: u32,
}

impl ShortcutBinding {
    pub const fn has_modifier(self) -> bool {
        self.win || self.ctrl || self.alt || self.shift
    }

    pub fn is_valid(self) -> bool {
        self.has_modifier()
            && self.vk != 0
            && !is_modifier_vk(self.vk)
            && vk_label(self.vk).is_some()
    }

    /// Returns ordered keycap labels (e.g. `["Ctrl", "Alt", "N"]`).
    pub fn key_labels(self) -> Vec<String> {
        let mut keys = Vec::with_capacity(5);
        if self.win {
            keys.push("Win".to_string());
        }
        if self.ctrl {
            keys.push("Ctrl".to_string());
        }
        if self.alt {
            keys.push("Alt".to_string());
        }
        if self.shift {
            keys.push("Shift".to_string());
        }
        if let Some(key) = vk_label(self.vk) {
            keys.push(key);
        }
        keys
    }

    /// Human-readable shortcut summary (e.g. `"Ctrl + Alt + N"`).
    pub fn label(self) -> String {
        self.key_labels().join(" + ")
    }

    pub fn win32_modifiers(self) -> HOT_KEY_MODIFIERS {
        let mut flags = MOD_NOREPEAT;
        if self.win {
            flags |= MOD_WIN;
        }
        if self.ctrl {
            flags |= MOD_CONTROL;
        }
        if self.alt {
            flags |= MOD_ALT;
        }
        if self.shift {
            flags |= MOD_SHIFT;
        }
        flags
    }
}

/// Returns `true` if `vk` is a pure modifier key (`Shift`, `Ctrl`, `Alt`, `Win`).
pub const fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5
    )
}

/// Maps a supported Win32 Virtual-Key code to a concise keycap label.
pub fn vk_label(vk: u32) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some(char::from(u8::try_from(vk).ok()?).to_string()),
        0x60..=0x69 => Some(format!("Num {}", vk - 0x60)),
        0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
        0x08 => Some("Backspace".to_string()),
        0x09 => Some("Tab".to_string()),
        0x0D => Some("Enter".to_string()),
        0x20 => Some("Space".to_string()),
        0x21 => Some("PgUp".to_string()),
        0x22 => Some("PgDn".to_string()),
        0x23 => Some("End".to_string()),
        0x24 => Some("Home".to_string()),
        0x25 => Some("Left".to_string()),
        0x26 => Some("Up".to_string()),
        0x27 => Some("Right".to_string()),
        0x28 => Some("Down".to_string()),
        0x2D => Some("Insert".to_string()),
        0x2E => Some("Delete".to_string()),
        0xBA => Some(";".to_string()),
        0xBB => Some("=".to_string()),
        0xBC => Some(",".to_string()),
        0xBD => Some("-".to_string()),
        0xBE => Some(".".to_string()),
        0xBF => Some("/".to_string()),
        0xC0 => Some("`".to_string()),
        0xDB => Some("[".to_string()),
        0xDC => Some("\\".to_string()),
        0xDD => Some("]".to_string()),
        0xDE => Some("'".to_string()),
        _ => None,
    }
}

/// User-configurable desktop preferences stored in `%LOCALAPPDATA%\OpenXiaomiBuds\prefs.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AppPrefs {
    #[serde(default)]
    pub start_with_windows: bool,
    #[serde(default)]
    pub noise_shortcut: Option<ShortcutBinding>,
    #[serde(default)]
    pub low_battery_notifications: bool,
    #[serde(default)]
    pub keep_connected_in_background: bool,
}

impl AppPrefs {
    /// Returns `true` when any background feature requires keeping the app alive in the tray.
    pub fn needs_background(&self) -> bool {
        self.active_noise_shortcut().is_some()
            || self.low_battery_notifications
            || self.keep_connected_in_background
    }

    /// Returns the active global noise-control shortcut if set and valid.
    pub fn active_noise_shortcut(&self) -> Option<ShortcutBinding> {
        self.noise_shortcut.filter(|s| s.is_valid())
    }

    pub fn load() -> Self {
        let mut prefs = prefs_path()
            .and_then(|path| {
                let raw = std::fs::read_to_string(&path).ok()?;
                match serde_json::from_str::<Self>(&raw) {
                    Ok(parsed) => Some(parsed),
                    Err(err) => {
                        tracing::warn!(%err, path = %path.display(), "failed to parse prefs.json; using defaults");
                        None
                    }
                }
            })
            .unwrap_or_default();
        prefs.start_with_windows = is_start_with_windows_registered();
        prefs
    }

    pub fn save(&self) {
        let Some(path) = prefs_path() else {
            return;
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            atomic_write(&path, &bytes);
        }
    }
}

fn prefs_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("prefs.json"))
}

const RUN_SUBKEY: windows_core::PCWSTR =
    windows_core::w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE_NAME: windows_core::PCWSTR = windows_core::w!("OpenXiaomiBuds");

/// Checks whether the current user's Windows startup `Run` key contains `OpenXiaomiBuds`.
fn is_start_with_windows_registered() -> bool {
    const MAX_RUN_VALUE_BYTES: u32 = 64 * 1024;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW,
    };

    let mut key = HKEY::default();
    // SAFETY: Constant NUL-terminated subkey name and valid output HKEY pointer.
    let open_err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            Some(0),
            KEY_QUERY_VALUE,
            &raw mut key,
        )
    };
    if open_err != ERROR_SUCCESS {
        return false;
    }

    let mut value_type = REG_VALUE_TYPE(0);
    let mut byte_len = 0u32;
    // SAFETY: `key` is an open registry key handle; querying type and required buffer size first.
    let size_err = unsafe {
        RegQueryValueExW(
            key,
            RUN_VALUE_NAME,
            None,
            Some(&raw mut value_type),
            None,
            Some(&raw mut byte_len),
        )
    };
    let matches_exe = if size_err == ERROR_SUCCESS
        && value_type == REG_SZ
        && (2..=MAX_RUN_VALUE_BYTES).contains(&byte_len)
        && byte_len.is_multiple_of(2)
    {
        let mut buf = vec![0u16; byte_len as usize / 2];
        let mut actual_len = byte_len;
        let mut read_type = REG_VALUE_TYPE(0);
        // SAFETY: `buf` is valid for `actual_len` bytes.
        let read_err = unsafe {
            RegQueryValueExW(
                key,
                RUN_VALUE_NAME,
                None,
                Some(&raw mut read_type),
                Some(buf.as_mut_ptr().cast::<u8>()),
                Some(&raw mut actual_len),
            )
        };
        if read_err == ERROR_SUCCESS
            && read_type == REG_SZ
            && actual_len >= 2
            && actual_len.is_multiple_of(2)
        {
            let units = (actual_len as usize / 2).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            let value = String::from_utf16_lossy(&buf[..end]);
            let expected = std::env::current_exe()
                .ok()
                .map(|exe| format!("\"{}\" --minimized", exe.display()));
            expected.is_some_and(|exp| value.eq_ignore_ascii_case(&exp))
        } else {
            false
        }
    } else {
        false
    };
    // SAFETY: `key` was opened by `RegOpenKeyExW` and is closed once here.
    unsafe {
        let _ = RegCloseKey(key);
    }
    matches_exe
}

/// Adds or removes `OpenXiaomiBuds` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn sync_start_with_windows(enabled: bool) -> Result<(), String> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegSetValueExW,
    };

    let mut key = HKEY::default();
    // SAFETY: Constant NUL-terminated subkey name and valid output HKEY pointer.
    let open_err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            Some(0),
            KEY_SET_VALUE,
            &raw mut key,
        )
    };
    if open_err != ERROR_SUCCESS {
        return Err(format!(
            "Could not open Windows startup registry key (error {})",
            open_err.0
        ));
    }

    let result = if enabled {
        match std::env::current_exe() {
            Ok(exe_path) => {
                let cmd = format!("\"{}\" --minimized", exe_path.display());
                let utf16: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let byte_len = utf16.len() * std::mem::size_of::<u16>();
                // SAFETY: `utf16` is a valid NUL-terminated UTF-16 buffer whose byte slice lives
                // for the duration of `RegSetValueExW`.
                let bytes =
                    unsafe { std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), byte_len) };
                // SAFETY: `key` is open with `KEY_SET_VALUE`, and `bytes` is a valid `REG_SZ`.
                let set_err =
                    unsafe { RegSetValueExW(key, RUN_VALUE_NAME, Some(0), REG_SZ, Some(bytes)) };
                if set_err == ERROR_SUCCESS {
                    Ok(())
                } else {
                    Err(format!(
                        "Could not write Windows startup entry (error {})",
                        set_err.0
                    ))
                }
            }
            Err(err) => Err(format!("Could not locate executable path: {err}")),
        }
    } else {
        // SAFETY: `key` is open with `KEY_SET_VALUE` and `RUN_VALUE_NAME` is NUL-terminated.
        let del_err = unsafe { RegDeleteValueW(key, RUN_VALUE_NAME) };
        if del_err == ERROR_SUCCESS || del_err == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!(
                "Could not remove Windows startup entry (error {})",
                del_err.0
            ))
        }
    };

    // SAFETY: `key` was opened by `RegOpenKeyExW` and is closed once here.
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_binding_validation_and_labels() {
        let valid = ShortcutBinding {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: u32::from(b'N'),
        };
        assert!(valid.has_modifier());
        assert!(valid.is_valid());
        assert_eq!(valid.key_labels(), vec!["Ctrl", "Alt", "N"]);
        assert_eq!(valid.label(), "Ctrl + Alt + N");

        let no_mod = ShortcutBinding {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            vk: u32::from(b'N'),
        };
        assert!(!no_mod.has_modifier());
        assert!(!no_mod.is_valid());

        let modifier_only = ShortcutBinding {
            ctrl: true,
            alt: false,
            shift: false,
            win: false,
            vk: 0x11, // VK_CONTROL
        };
        assert!(is_modifier_vk(0x11));
        assert!(!modifier_only.is_valid());
        assert_eq!(vk_label(0x70).as_deref(), Some("F1"));
        assert_eq!(vk_label(0x7B).as_deref(), Some("F12"));
        assert_eq!(vk_label(0x60).as_deref(), Some("Num 0"));
        assert_eq!(vk_label(0x00), None);
    }

    #[test]
    fn app_prefs_needs_background_and_serde_roundtrip() {
        let mut prefs = AppPrefs::default();
        assert!(!prefs.needs_background());
        assert_eq!(prefs.active_noise_shortcut(), None);

        prefs.low_battery_notifications = true;
        assert!(prefs.needs_background());

        prefs.low_battery_notifications = false;
        prefs.noise_shortcut = Some(ShortcutBinding {
            ctrl: true,
            alt: false,
            shift: true,
            win: false,
            vk: u32::from(b'A'),
        });
        assert!(prefs.needs_background());
        assert!(prefs.active_noise_shortcut().is_some());

        let json = serde_json::to_string(&prefs).unwrap();
        let back: AppPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(back.noise_shortcut, prefs.noise_shortcut);
        assert_eq!(
            back.low_battery_notifications,
            prefs.low_battery_notifications
        );
        assert!(!back.keep_connected_in_background);

        prefs.keep_connected_in_background = true;
        assert!(prefs.needs_background());
        let json2 = serde_json::to_string(&prefs).unwrap();
        let back2: AppPrefs = serde_json::from_str(&json2).unwrap();
        assert!(back2.keep_connected_in_background);
    }
}
