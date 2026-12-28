//! Unidirectional state model and typed messages for the `WinUI` 3 desktop companion.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use buds_protocol::catalog::{CloudDeviceInfo, NoiseWearRequirement, ProductCatalog};
use buds_protocol::commands::{config_id, is_writable_config, read_config_id_for};
use buds_protocol::models::{
    AncDepthControl, BatterySnapshot, CommuteMode, CustomEqState, EqPreset, FindTarget,
    FirmwareVersion, FitQuality, FitTestKind, GestureEntry, GestureSide, GestureType,
    MAINSTREAM_EQ_PRESETS, NoiseCycleMask, NoiseMode, NotificationVolume, SoundScene,
    SpatialAudioMode, SpatialConfig, VoiceDetectionMode, WearStatus, standard_transparency_levels,
};
use buds_transport::{PairedDevice, PairedDeviceScan, TransportKind, format_mac};
use serde::{Deserialize, Serialize};
#[cfg(windows)]
use windows_reactor::{ContentDialogResult, EncodedImage, KeyEventInfo};

use crate::cloud::{CachedDeviceVisual, load_device_cache, save_device_cache};
use crate::prefs::{AppPrefs, ShortcutBinding};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected(TransportKind),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ActiveTab {
    #[default]
    Noise,
    Sound,
    Gestures,
    Settings,
    About,
    AppSettings,
}

#[derive(Debug, Clone, Default)]
pub enum DeviceImageState {
    #[default]
    Loading,
    #[cfg(windows)]
    Loaded(EncodedImage),
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmDialog {
    FindEarphones(FindTarget),
    ResetCustomEq,
    RenameDevice,
    EditShortcut,
    PersonalizedAncNeedFitTest,
    PersonalizedAncReuseOrRetest,
}

/// Persisted outer-window placement in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl SavedWindowPlacement {
    pub fn is_valid(&self) -> bool {
        let Some(right) = self.x.checked_add(self.width) else {
            return false;
        };
        let Some(bottom) = self.y.checked_add(self.height) else {
            return false;
        };
        if self.width < 760 || self.height < 520 || self.x <= -32_000 || self.y <= -32_000 {
            return false;
        }
        rect_intersects_any_monitor(self.x, self.y, right, bottom)
    }
}

/// Rejects saved placements from unplugged external monitors so the window never restores
/// off-screen.
#[cfg(windows)]
fn rect_intersects_any_monitor(left: i32, top: i32, right: i32, bottom: i32) -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect,
    };
    // Validate the titlebar-grab region rather than the entire window rect so the titlebar
    // and caption buttons can never be restored off-screen.
    let titlebar = RECT {
        left,
        top,
        right,
        bottom: top.saturating_add(40).min(bottom),
    };
    // SAFETY: `titlebar` is a valid stack `RECT` passed by pointer to `MonitorFromRect`.
    let hmon = unsafe { MonitorFromRect(&raw const titlebar, MONITOR_DEFAULTTONULL) };
    if hmon.is_invalid() {
        return false;
    }
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `info.cbSize` is initialized and `hmon` is a valid monitor handle.
    if !unsafe { GetMonitorInfoW(hmon, &raw mut info) }.as_bool() {
        return true;
    }
    let work = info.rcWork;
    let overlap_x = titlebar.right.min(work.right) - titlebar.left.max(work.left);
    let overlap_y = titlebar.bottom.min(work.bottom) - titlebar.top.max(work.top);
    overlap_x >= 100 && overlap_y >= 20
}

#[cfg(not(windows))]
fn rect_intersects_any_monitor(_left: i32, _top: i32, _right: i32, _bottom: i32) -> bool {
    true
}

/// Lightweight UI preferences persisted to `%LOCALAPPDATA%\OpenXiaomiBuds\ui_prefs.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPrefs {
    #[serde(default)]
    pub active_tab: ActiveTab,
    #[serde(default)]
    pub window_placement: Option<SavedWindowPlacement>,
}

/// Complete UI state rendered by the `WinUI` 3 desktop dashboard.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppState {
    pub active_tab: ActiveTab,
    pub prefs: AppPrefs,
    pub saved_window_placement: Option<SavedWindowPlacement>,
    pub paired_devices: Vec<PairedDevice>,
    pub selected_device_id: Option<String>,
    pub session_generation: u64,
    pub persisted_device_id: Option<String>,
    pub auto_connect_attempted: bool,
    pub device_name: String,
    pub status: ConnectionStatus,
    pub status_banner: Option<(BannerSeverity, String)>,
    pub banner_generation: u64,
    pub vid_pid: Option<(u16, u16)>,
    pub color_type: Option<u8>,
    pub cloud_catalog: Option<ProductCatalog>,
    pub catalog_sync_done: bool,
    pub cloud_device: Option<CloudDeviceInfo>,
    pub device_visual_cache: HashMap<String, CachedDeviceVisual>,
    pub device_image_url: Option<String>,
    pub device_image: DeviceImageState,
    pub firmware_left: Option<FirmwareVersion>,
    pub firmware_right: Option<FirmwareVersion>,
    pub edr_address: Option<[u8; 6]>,
    pub ble_address: Option<[u8; 6]>,
    pub serial_number: Option<String>,

    // Telemetry
    pub battery: BatterySnapshot,
    pub wear_status: Option<WearStatus>,
    pub bluetooth_96k_blocked: bool,

    // Read-verified config IDs for the current session
    pub verified_configs: HashSet<u16>,
    /// Last firmware-confirmed raw payload per `config_id` in the active session, used to roll back
    /// optimistic UI mutations if both a config write and its follow-up readback fail.
    pub confirmed_configs: HashMap<u16, Vec<u8>>,
    /// Merged firmware-confirmed gesture entries (`0x0002`) so partial single-gesture updates never
    /// lose other confirmed gestures on rollback.
    pub confirmed_gestures: Vec<GestureEntry>,
    /// Merged firmware-confirmed noise-cycle masks (`0x000A`) per ear so single-ear updates never
    /// lose the opposite ear on rollback.
    pub confirmed_noise_cycle_left: Option<NoiseCycleMask>,
    pub confirmed_noise_cycle_right: Option<NoiseCycleMask>,
    /// Merged firmware-confirmed noise mode and per-mode levels (`0x000B`) so 1-byte mode-only
    /// updates never lose confirmed ANC/Transparency levels on rollback.
    pub confirmed_noise_mode: Option<NoiseMode>,
    pub confirmed_anc_level: Option<u8>,
    pub confirmed_transparency_level: Option<u8>,
    pub initial_probe_done: bool,

    // Noise control
    pub noise_mode: NoiseMode,
    pub anc_level: u8,
    pub transparency_level: u8,
    pub smart_denoise: bool,
    pub auto_noise: bool,
    pub adaptive_sense: bool,
    pub personalized_anc: bool,
    pub ear_canal_detection_exist: bool,
    pub commute_mode: CommuteMode,

    // Audio
    pub eq_preset: EqPreset,
    pub custom_eq: Option<CustomEqState>,
    pub spatial: SpatialConfig,
    pub virtual_surround: bool,
    pub spatial_audio_mode: SpatialAudioMode,
    pub scene: Option<SoundScene>,
    pub notification_sound: bool,
    pub notification_volume: Option<NotificationVolume>,
    pub adaptive_volume: bool,
    pub enhanced_sound: bool,

    // Gestures & long-press noise control cycle
    pub active_gesture_side: GestureSide,
    pub gestures: Vec<GestureEntry>,
    pub noise_cycle_left: Option<NoiseCycleMask>,
    pub noise_cycle_right: Option<NoiseCycleMask>,

    // Device settings
    pub wear_detection: bool,
    pub wear_detection_supported: bool,
    pub auto_answer_phone: bool,
    pub voice_detection: VoiceDetectionMode,
    pub low_latency: bool,
    pub dual_connection: bool,
    pub find_expanded: bool,
    pub find_ringing: Option<FindTarget>,
    pub fit_testing: bool,
    pub fit_test_generation: u64,
    pub fit_result: Option<(FitQuality, FitQuality)>,
    pub rename_in_flight: bool,
    pub rename_draft: String,
    pub shortcut_draft: Option<ShortcutBinding>,
    pub shortcut_draft_invalid: bool,
    pub pending_dialog: Option<ConfirmDialog>,
    pub is_light_theme: bool,
    /// Monotonic counter bumped whenever a guarded `ToggleSwitch` is rejected so `WinUI` 3 snaps back.
    pub toggle_revert_gen: u64,
    pub slider_revert_gen: u64,
    pub initial_focus_sink_active: bool,
}

impl Default for AppState {
    fn default() -> Self {
        let ui_prefs = load_ui_prefs();
        Self {
            active_tab: ui_prefs.active_tab,
            prefs: AppPrefs::load(),
            saved_window_placement: ui_prefs
                .window_placement
                .filter(SavedWindowPlacement::is_valid),
            paired_devices: Vec::new(),
            selected_device_id: None,
            session_generation: 0,
            persisted_device_id: load_last_device_id(),
            auto_connect_attempted: false,
            device_name: "Xiaomi Earbuds".to_string(),
            status: ConnectionStatus::Disconnected,
            status_banner: None,
            banner_generation: 0,
            vid_pid: None,
            color_type: None,
            cloud_catalog: None,
            catalog_sync_done: false,
            cloud_device: None,
            device_visual_cache: load_device_cache(),
            device_image_url: None,
            device_image: DeviceImageState::Loading,
            firmware_left: None,
            firmware_right: None,
            edr_address: None,
            ble_address: None,
            serial_number: None,
            battery: BatterySnapshot::default(),
            wear_status: None,
            bluetooth_96k_blocked: false,
            verified_configs: HashSet::new(),
            confirmed_configs: HashMap::new(),
            confirmed_gestures: Vec::new(),
            confirmed_noise_cycle_left: None,
            confirmed_noise_cycle_right: None,
            confirmed_noise_mode: None,
            confirmed_anc_level: None,
            confirmed_transparency_level: None,
            initial_probe_done: false,
            noise_mode: NoiseMode::Off,
            anc_level: 0,
            transparency_level: 0,
            smart_denoise: false,
            auto_noise: false,
            adaptive_sense: false,
            personalized_anc: false,
            ear_canal_detection_exist: false,
            commute_mode: CommuteMode::Off,
            eq_preset: EqPreset::Balanced,
            custom_eq: None,
            spatial: SpatialConfig::default(),
            virtual_surround: false,
            spatial_audio_mode: SpatialAudioMode::Xiaomi,
            scene: None,
            notification_sound: false,
            notification_volume: None,
            adaptive_volume: false,
            enhanced_sound: false,
            active_gesture_side: GestureSide::Left,
            gestures: Vec::new(),
            noise_cycle_left: None,
            noise_cycle_right: None,
            wear_detection: true,
            wear_detection_supported: true,
            auto_answer_phone: false,
            voice_detection: VoiceDetectionMode::Off,
            low_latency: false,
            dual_connection: false,
            find_expanded: false,
            find_ringing: None,
            fit_testing: false,
            fit_test_generation: 0,
            fit_result: None,
            rename_in_flight: false,
            rename_draft: String::new(),
            shortcut_draft: None,
            shortcut_draft_invalid: false,
            pending_dialog: None,
            is_light_theme: crate::bridge::detect_is_light_theme(),
            toggle_revert_gen: 0,
            slider_revert_gen: 0,
            initial_focus_sink_active: true,
        }
    }
}

impl AppState {
    pub fn is_connected(&self) -> bool {
        matches!(self.status, ConnectionStatus::Connected(_))
    }

    pub fn is_connecting(&self) -> bool {
        matches!(self.status, ConnectionStatus::Connecting)
    }

    /// Returns `true` when the user should see a Retry/Refresh trigger (disconnected or failed).
    pub fn show_retry_controls(&self) -> bool {
        matches!(
            self.status,
            ConnectionStatus::Disconnected | ConnectionStatus::Error(_)
        )
    }

    /// Sets the active `InfoBar` banner and returns its monotonic generation token.
    pub fn set_banner(&mut self, severity: BannerSeverity, message: impl Into<String>) -> u64 {
        self.banner_generation = self.banner_generation.wrapping_add(1);
        self.status_banner = Some((severity, message.into()));
        self.banner_generation
    }

    /// Clears the active `InfoBar` banner.
    pub fn clear_banner(&mut self) {
        self.banner_generation = self.banner_generation.wrapping_add(1);
        self.status_banner = None;
    }

    /// Resets per-session device settings before populating state for a new connection.
    ///
    /// When `preserve_visual` is `true` (reconnecting to the same device), the cached/loaded
    /// earbud artwork and cloud identity stay visible so the sidebar never flickers.
    pub fn reset_device_state(&mut self, preserve_visual: bool) {
        if !preserve_visual {
            self.vid_pid = None;
            self.color_type = None;
            self.cloud_device = None;
            self.device_image_url = None;
            self.device_image = DeviceImageState::Loading;
            self.firmware_left = None;
            self.firmware_right = None;
            self.serial_number = None;
        }
        self.edr_address = None;
        self.ble_address = None;
        self.wear_status = None;
        self.bluetooth_96k_blocked = false;
        self.verified_configs.clear();
        self.confirmed_configs.clear();
        self.confirmed_gestures.clear();
        self.confirmed_noise_cycle_left = None;
        self.confirmed_noise_cycle_right = None;
        self.confirmed_noise_mode = None;
        self.confirmed_anc_level = None;
        self.confirmed_transparency_level = None;
        self.initial_probe_done = false;
        self.noise_mode = NoiseMode::Off;
        self.anc_level = 0;
        self.transparency_level = 0;
        self.smart_denoise = false;
        self.auto_noise = false;
        self.adaptive_sense = false;
        self.personalized_anc = false;
        self.ear_canal_detection_exist = false;
        self.commute_mode = CommuteMode::Off;
        self.eq_preset = EqPreset::Balanced;
        self.custom_eq = None;
        self.spatial = SpatialConfig::default();
        self.virtual_surround = false;
        self.spatial_audio_mode = SpatialAudioMode::Xiaomi;
        self.scene = None;
        self.notification_sound = false;
        self.notification_volume = None;
        self.adaptive_volume = false;
        self.enhanced_sound = false;
        self.gestures.clear();
        self.noise_cycle_left = None;
        self.noise_cycle_right = None;
        self.wear_detection = true;
        self.wear_detection_supported = true;
        self.auto_answer_phone = false;
        self.voice_detection = VoiceDetectionMode::Off;
        self.low_latency = false;
        self.dual_connection = false;
        self.find_expanded = false;
        self.find_ringing = None;
        self.fit_testing = false;
        self.fit_result = None;
        self.rename_in_flight = false;
        self.rename_draft.clear();
        if !matches!(self.pending_dialog, Some(ConfirmDialog::EditShortcut)) {
            self.pending_dialog = None;
        }
    }

    /// Restores cached `(vid, pid)`, `color_type`, and artwork URL for `selected_device_id`
    /// so the sidebar shows the earbud photo immediately even while disconnected.
    ///
    /// Returns a URL that should be loaded from disk/network if it is not already loaded.
    pub fn restore_cached_visual_for_selected(&mut self) -> Option<String> {
        let id = self.selected_device_id.as_deref()?;
        let cached = self.device_visual_cache.get(id)?.clone();

        if self.vid_pid.is_none()
            && let (Some(v), Some(p)) = (cached.vid, cached.pid)
        {
            self.vid_pid = Some((v, p));
        }
        if self.color_type.is_none() {
            self.color_type = cached.color_type;
        }
        if self.firmware_left.is_none() {
            self.firmware_left = cached.firmware_left;
        }
        if self.firmware_right.is_none() {
            self.firmware_right = cached.firmware_right;
        }
        if self.serial_number.is_none() {
            self.serial_number = cached.serial_number;
        }
        if let Some(url) = cached.image_url {
            let already_loaded = self.device_image_url.as_deref() == Some(url.as_str())
                && !matches!(self.device_image, DeviceImageState::Unavailable);
            if !already_loaded {
                self.device_image_url = Some(url.clone());
                self.device_image = DeviceImageState::Loading;
                return Some(url);
            }
        }
        None
    }

    /// Resolves `cloud_device` from `cloud_catalog` (by `(vid, pid)` when known, otherwise by
    /// paired device name so disconnected earbuds still get their official artwork) and persists
    /// the resolved visual entry to `device_cache.json`.
    ///
    /// Returns a newly resolved product image URL if it should be fetched.
    pub fn refresh_cloud_device(&mut self) -> Option<String> {
        let found = self.cloud_catalog.as_ref().and_then(|c| {
            self.vid_pid
                .and_then(|(vid, pid)| c.find_by_vid_pid(vid, pid))
                .or_else(|| {
                    self.selected_device_id
                        .is_some()
                        .then(|| c.find_by_name(&self.device_name))
                        .flatten()
                })
                .cloned()
        });
        if self.cloud_catalog.is_some() {
            self.cloud_device = found;
        }

        // Only resolve product artwork when hardware `color_type` is actually known (from
        // `device_cache.json` or live `GET_TARGET_INFO`), never falling back to `default_color`.
        let next_url = self.color_type.and_then(|c| {
            self.cloud_device
                .as_ref()
                .and_then(|d| d.icon_url_for_exact_color(c))
                .map(ToOwned::to_owned)
        });

        self.persist_visual_cache(next_url.as_deref());

        if let Some(url) = next_url {
            let needs_fetch = self.device_image_url.as_deref() != Some(url.as_str())
                || matches!(self.device_image, DeviceImageState::Unavailable);
            if needs_fetch {
                self.device_image_url = Some(url.clone());
                self.device_image = DeviceImageState::Loading;
                return Some(url);
            }
            return None;
        }

        if self.cloud_catalog.is_some() && self.cloud_device.is_none() && self.catalog_sync_done {
            self.device_image_url = None;
            self.device_image = DeviceImageState::Unavailable;
        } else if self.device_image_url.is_none()
            && (self.color_type.is_none() || self.catalog_sync_done)
        {
            self.device_image = DeviceImageState::Unavailable;
        }
        None
    }

    pub fn persist_device_cache(&mut self) {
        self.persist_visual_cache(None);
    }

    fn persist_visual_cache(&mut self, resolved_url: Option<&str>) {
        let Some(id) = self.selected_device_id.clone() else {
            return;
        };
        if self.color_type.is_none()
            && self.vid_pid.is_none()
            && self.firmware_left.is_none()
            && self.firmware_right.is_none()
            && self.serial_number.is_none()
            && resolved_url.is_none()
            && self.device_image_url.is_none()
        {
            return;
        }
        let image_url = resolved_url
            .map(ToOwned::to_owned)
            .or_else(|| self.device_image_url.clone());
        let entry = CachedDeviceVisual {
            vid: self.vid_pid.map(|(v, _)| v),
            pid: self.vid_pid.map(|(_, p)| p),
            color_type: self.color_type,
            device_name: self.device_name.clone(),
            image_url,
            firmware_left: self.firmware_left,
            firmware_right: self.firmware_right,
            serial_number: self.serial_number.clone(),
        };
        if self.device_visual_cache.get(&id) != Some(&entry) {
            self.device_visual_cache.insert(id, entry);
            save_device_cache(&self.device_visual_cache);
        }
    }

    pub fn can_write_config(&self, config_id: u16) -> bool {
        let read_id = read_config_id_for(config_id);
        if !self.is_connected()
            || !is_writable_config(config_id)
            || !(self.verified_configs.contains(&config_id)
                || self.verified_configs.contains(&read_id))
        {
            return false;
        }
        let fw = self.firmware_left.or(self.firmware_right);
        self.cloud_device
            .as_ref()
            .and_then(|d| d.allows_config_for_fw(config_id, fw))
            .unwrap_or(true)
    }

    /// Returns `true` when Bluetooth device rename (`0x0008`, `SET`-only on most firmware) is available.
    pub fn supports_rename(&self) -> bool {
        self.is_connected()
    }

    /// Returns `true` when Custom EQ bands can currently be edited or reset.
    pub fn can_edit_custom_eq(&self) -> bool {
        self.can_write_config(config_id::CUSTOM_EQ)
            && self.custom_eq.is_some()
            && !(self.spatial.spatial_enabled() && self.spatial_blocks_eq())
            && self.eq_preset == EqPreset::Personalized
    }

    /// Returns `true` when enabling Dimensional/Spatial audio disables EQ on this model (L71 only).
    pub fn spatial_blocks_eq(&self) -> bool {
        self.cloud_device
            .as_ref()
            .is_some_and(CloudDeviceInfo::spatial_blocks_eq)
    }

    /// Returns `true` when this device model is affected by the 96 kHz spatial audio restriction.
    pub fn spatial_blocked_by_96k(&self) -> bool {
        self.cloud_device
            .as_ref()
            .is_some_and(CloudDeviceInfo::spatial_blocked_by_96k)
    }

    /// Returns `true` when 96 kHz is currently blocking Spatial Audio on this model.
    pub fn is_96k_blocked_for_device(&self) -> bool {
        self.bluetooth_96k_blocked && self.spatial_blocked_by_96k()
    }

    /// Supported Spatial Audio modes from cloud `func_id 2020`.
    pub fn spatial_audio_modes(&self) -> Vec<SpatialAudioMode> {
        self.cloud_device.as_ref().map_or_else(
            || vec![SpatialAudioMode::Xiaomi, SpatialAudioMode::Dolby],
            CloudDeviceInfo::spatial_audio_modes,
        )
    }

    /// Wear-status requirement for ANC/Transparency changes on this model.
    pub fn noise_wear_requirement(&self) -> NoiseWearRequirement {
        let fw = self.firmware_left.or(self.firmware_right);
        self.cloud_device
            .as_ref()
            .map_or(NoiseWearRequirement::BothEars, |d| {
                d.noise_wear_requirement(fw)
            })
    }

    /// Returns `true` when Adaptive ANC uses legacy `0x0B` level `3`/off-level instead of `0x0025`.
    pub fn uses_legacy_adaptive_anc(&self) -> bool {
        self.cloud_device
            .as_ref()
            .is_some_and(CloudDeviceInfo::uses_legacy_adaptive_anc)
    }

    /// Wire level sent on `0x0B` when turning legacy Adaptive ANC off (`2` for `1002`, else `5`).
    pub fn legacy_adaptive_anc_off_level(&self) -> u8 {
        self.cloud_device
            .as_ref()
            .map_or(2, CloudDeviceInfo::legacy_adaptive_anc_off_level)
    }

    /// Returns `true` when this device is O74 (`0x2717` / `0x50B8|0x50D7`).
    pub fn is_o74(&self) -> bool {
        self.cloud_device
            .as_ref()
            .is_some_and(CloudDeviceInfo::is_o74)
    }

    /// Returns `true` when transparency mode is supported (`!NoiseReductionVM.noTrans()`).
    pub fn supports_transparency(&self) -> bool {
        let fw = self.firmware_left.or(self.firmware_right);
        self.cloud_device
            .as_ref()
            .and_then(|d| d.supports_transparency(fw))
            .unwrap_or(true)
    }

    /// ANC depth control resolved from cloud `tws_gear`, falling back to standard 3-level buttons
    /// when uncataloged, or `None` when the model only exposes a single fixed ANC level.
    pub fn anc_depth_control(&self) -> Option<AncDepthControl> {
        match self
            .cloud_device
            .as_ref()
            .and_then(CloudDeviceInfo::anc_depth_control)
        {
            Some(opt) => opt,
            None => Some(AncDepthControl::standard_3_level()),
        }
    }

    /// Transparency mode options resolved from cloud `tws_gear` (`1004`/`1005`), falling back to
    /// standard modes when uncataloged.
    pub fn transparency_levels(&self) -> Vec<(u8, String)> {
        self.cloud_device
            .as_ref()
            .and_then(|d| d.transparency_levels_for_fw(self.firmware_left.or(self.firmware_right)))
            .unwrap_or_else(standard_transparency_levels)
    }

    /// EQ presets resolved from cloud `2006`/`2016` `extra_data` (including firmware-gated
    /// `ota_sound_effect` overrides), falling back to mainstream presets when uncataloged.
    pub fn eq_presets(&self) -> Vec<EqPreset> {
        let fw = self.firmware_left.or(self.firmware_right);
        self.cloud_device
            .as_ref()
            .and_then(|d| d.eq_presets(fw))
            .unwrap_or_else(|| MAINSTREAM_EQ_PRESETS.to_vec())
    }

    /// Supported Scene Rendering modes resolved from cloud `2009` `sound_render.scenes`.
    pub fn supported_scenes(&self) -> Vec<SoundScene> {
        self.cloud_device
            .as_ref()
            .and_then(CloudDeviceInfo::supported_scenes)
            .unwrap_or_else(|| {
                vec![
                    SoundScene::Standard,
                    SoundScene::Music,
                    SoundScene::Video,
                    SoundScene::Game,
                    SoundScene::Audiobook,
                ]
            })
    }

    /// Whether head tracking is supported (cloud `func_id = 2004` when available, plus `0x001D`).
    pub fn supports_head_tracking(&self) -> bool {
        if !self.can_write_config(config_id::SPATIAL_AUDIO) {
            return false;
        }
        self.cloud_device
            .as_ref()
            .and_then(CloudDeviceInfo::supports_head_tracking)
            .unwrap_or(true)
    }

    /// Whether in-ear / wear detection is supported (`0x09` run-info + cloud `func_id = 3002`).
    pub fn supports_wear_detection(&self) -> bool {
        if !self.wear_detection_supported {
            return false;
        }
        self.cloud_device
            .as_ref()
            .and_then(CloudDeviceInfo::supports_wear_detection)
            .unwrap_or(true)
    }

    /// Returns the fit test protocol for the connected earphones, if supported.
    ///
    /// Strictly gated by cloud `func_list` (`3003` -> `EarTip` `0x0005`/`0x0006`,
    /// `3013` -> `EarCanal` `0x003C`/`0x003D`). Never gated by `0x003E`, which only
    /// indicates whether saved ear-canal calibration data already exists on the earbuds.
    pub fn fit_test_kind(&self) -> Option<FitTestKind> {
        if !self.is_connected() {
            return None;
        }
        self.cloud_device
            .as_ref()
            .filter(|dev| !dev.func_list.is_empty())
            .and_then(CloudDeviceInfo::fit_test_kind)
    }

    pub fn active_noise_level(&self) -> u8 {
        match self.noise_mode {
            NoiseMode::Transparency => self.transparency_level,
            NoiseMode::Off | NoiseMode::Anc => self.anc_level,
        }
    }

    pub fn set_noise_level_for_mode(&mut self, mode: NoiseMode, level: u8) {
        match mode {
            NoiseMode::Transparency => self.transparency_level = level,
            NoiseMode::Anc => self.anc_level = level,
            NoiseMode::Off => {}
        }
    }

    pub fn bool_config_mut(&mut self, id: u16) -> Option<&mut bool> {
        match id {
            config_id::SMART_DENOISE => Some(&mut self.smart_denoise),
            config_id::AUTO_NOISE => Some(&mut self.auto_noise),
            config_id::ADAPTIVE_SENSE => Some(&mut self.adaptive_sense),
            config_id::PERSONALIZED_ANC => Some(&mut self.personalized_anc),
            config_id::NOTIFICATION_SOUND => Some(&mut self.notification_sound),
            config_id::ADAPTIVE_VOLUME => Some(&mut self.adaptive_volume),
            config_id::ENHANCED_SOUND => Some(&mut self.enhanced_sound),
            config_id::AUTO_ANSWER_PHONE => Some(&mut self.auto_answer_phone),
            config_id::LOW_LATENCY => Some(&mut self.low_latency),
            config_id::DUAL_CONNECTION => Some(&mut self.dual_connection),
            _ => None,
        }
    }

    pub fn matches_selected_address(&self, ble_address: u64) -> bool {
        let Some(selected_id) = self.selected_device_id.as_deref() else {
            return false;
        };
        self.paired_devices
            .iter()
            .find(|d| d.id == selected_id)
            .is_some_and(|d| {
                d.ble_address == Some(ble_address) || d.edr_address == Some(ble_address)
            })
    }

    /// Official sales model number from Xiaomi's cloud catalog (e.g. `"M2549E1"`).
    fn resolved_sales_model(&self) -> Option<&str> {
        self.cloud_device
            .as_ref()
            .and_then(CloudDeviceInfo::sales_model)
    }

    /// Marketing model name paired with the hardware sales model (e.g. `"Redmi Buds 8 Pro (M2549E1)"`).
    pub fn resolved_model_display(&self) -> Option<String> {
        let marketing = self
            .cloud_device
            .as_ref()
            .map(|d| d.name.trim())
            .filter(|n| !n.is_empty());
        let sales = self.resolved_sales_model();
        match (marketing, sales) {
            (Some(name), Some(code)) => Some(format!("{name} ({code})")),
            (Some(name), None) => Some(name.to_string()),
            (None, Some(code)) => Some(code.to_string()),
            (None, None) => None,
        }
    }

    /// Formats the primary Bluetooth MAC address (EDR from `0x09`, falling back to paired device).
    pub fn resolved_mac_address(&self) -> Option<String> {
        if let Some(b) = self.edr_address {
            let addr = u64::from_be_bytes([0, 0, b[0], b[1], b[2], b[3], b[4], b[5]]);
            return Some(format_mac(addr));
        }
        let selected = self
            .selected_device_id
            .as_deref()
            .and_then(|id| self.paired_devices.iter().find(|d| d.id == id))?;
        selected
            .edr_address
            .or(selected.ble_address)
            .map(format_mac)
    }

    pub fn transport_label(&self) -> &'static str {
        match self.status {
            ConnectionStatus::Disconnected | ConnectionStatus::Error(_) => "Disconnected",
            ConnectionStatus::Connecting => "Connecting…",
            ConnectionStatus::Connected(_) => "Connected",
        }
    }

    pub fn ui_prefs(&self) -> UiPrefs {
        UiPrefs {
            active_tab: self.active_tab,
            window_placement: self.saved_window_placement,
        }
    }
}

/// User actions and background Bluetooth/cloud events handled on the `WinUI` 3 UI thread.
#[derive(Debug, Clone)]
pub enum AppMessage {
    ThemeChanged(bool),
    NoOp,
    ClearInitialFocusSink,
    SelectTab(ActiveTab),
    DismissBanner,
    AutoDismissBanner(u64),
    RefreshDevices,
    SelectDevice(String),
    ConnectClicked,
    WindowPlacementChanged(SavedWindowPlacement),

    // App settings
    SetStartWithWindows(bool),
    OpenShortcutDialog,
    ClearShortcutDraft,
    #[cfg(windows)]
    ShortcutKeyPressed(KeyEventInfo),
    SetLowBatteryNotifications(bool),
    SetKeepConnectedInBackground(bool),
    ClearCache,
    CacheCleared(Result<(), String>),

    // Tray & background lifecycle
    HookMainWindow,
    EnteredBackground,
    EnteredForeground,
    HotkeyCycleNoise,
    HotkeyRegistrationFailed,
    BackgroundIdleDisconnect(u64),

    // User controls
    SetNoiseMode(NoiseMode),
    SetNoiseLevel(u8),
    SetBoolConfig {
        config_id: u16,
        enabled: bool,
    },
    SetCommuteMode(CommuteMode),
    SetEqPreset(EqPreset),
    SetCustomEqBand {
        index: usize,
        gain_db: i8,
    },
    RequestResetCustomEq,
    ResetCustomEq,
    SetSpatialAudio(bool),
    SetSpatialAudioMode(SpatialAudioMode),
    SetHeadTracking(bool),
    SetVirtualSurround(bool),
    SetScene(Option<SoundScene>),
    SetNotificationVolume(u8),
    SetVoiceDetection(VoiceDetectionMode),
    SelectGestureSide(GestureSide),
    SetGesture {
        gesture: GestureType,
        side: GestureSide,
        action: u8,
    },
    SetNoiseCycleMode {
        side: GestureSide,
        mode: NoiseMode,
        enabled: bool,
    },
    SetWearDetection(bool),
    SetFindExpanded(bool),
    RequestFindDevice(FindTarget),
    StartFitTest,
    CancelFitTest,
    StartRenameDevice,
    RenameDraftChanged(String),
    DeviceRenamed {
        generation: u64,
        name: String,
    },
    DeviceRenameFailed {
        generation: u64,
        previous_name: String,
        reason: String,
    },
    FitTestFinished {
        generation: u64,
        fit_gen: u64,
        result: Option<(FitQuality, FitQuality)>,
        message: Option<String>,
    },
    #[cfg(windows)]
    DialogClosed(ContentDialogResult),

    // Background worker -> UI events
    CatalogLoaded {
        catalog: ProductCatalog,
        is_final: bool,
    },
    CatalogSyncFailed,
    DeviceImageLoaded {
        url: String,
        bytes: Vec<u8>,
    },
    DeviceImageFailed {
        url: String,
    },
    DevicesLoaded(PairedDeviceScan),
    RefreshDevicesFailed(String),
    OsDeviceConnectionChanged {
        device_id: String,
        mac_address: Option<u64>,
        transport: TransportKind,
        connected: bool,
    },
    PassiveAdvertSeen {
        ble_address: u64,
        edr_address: Option<u64>,
        vendor_id: u16,
        product_id: u16,
        battery: BatterySnapshot,
    },
    SessionConnected {
        generation: u64,
        transport: TransportKind,
        vid: Option<u16>,
        pid: Option<u16>,
        color_type: Option<u8>,
        battery: Option<BatterySnapshot>,
    },
    RunInfoLoaded {
        generation: u64,
        wear_detection: Option<bool>,
        anc_mode: Option<NoiseMode>,
        edr_address: Option<[u8; 6]>,
        ble_address: Option<[u8; 6]>,
    },
    NoiseModeUpdated {
        generation: u64,
        mode: NoiseMode,
    },
    ConnectUnreachable {
        generation: u64,
    },
    SessionDisconnected {
        generation: u64,
        reason: String,
    },
    BatteryUpdated {
        generation: u64,
        battery: BatterySnapshot,
    },
    ConfigUpdated {
        generation: u64,
        config_id: u16,
        value: Vec<u8>,
    },
    ConfigRevert {
        generation: u64,
        config_id: u16,
    },
    InitialProbeCompleted {
        generation: u64,
    },
    FindDeviceFailed {
        generation: u64,
        was_stopping: bool,
        reason: String,
    },
    ErrorOccurred {
        generation: u64,
        message: String,
    },
}

/// Shared `%LOCALAPPDATA%\OpenXiaomiBuds` directory used for caches and persisted state.
pub fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .map(|base| base.join("OpenXiaomiBuds"))
}

fn last_device_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("last_device.txt"))
}

fn load_last_device_id() -> Option<String> {
    let raw = last_device_path().and_then(|p| std::fs::read_to_string(p).ok())?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub fn save_last_device_id(id: &str) {
    let Some(path) = last_device_path() else {
        return;
    };
    crate::cloud::atomic_write(&path, id.as_bytes());
}

fn ui_prefs_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("ui_prefs.json"))
}

fn load_ui_prefs() -> UiPrefs {
    let Some(path) = ui_prefs_path() else {
        return UiPrefs::default();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return UiPrefs::default();
    };
    match serde_json::from_str::<UiPrefs>(&raw) {
        Ok(prefs) => prefs,
        Err(err) => {
            tracing::warn!(%err, path = %path.display(), "failed to parse ui_prefs.json; using defaults");
            UiPrefs::default()
        }
    }
}

pub fn save_ui_prefs(prefs: &UiPrefs) {
    let Some(path) = ui_prefs_path() else {
        return;
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(prefs) {
        crate::cloud::atomic_write(&path, &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_window_placement_validation() {
        let ok = SavedWindowPlacement {
            x: 100,
            y: 100,
            width: 900,
            height: 700,
            maximized: false,
        };
        assert!(ok.is_valid());

        let too_small = SavedWindowPlacement { width: 100, ..ok };
        assert!(!too_small.is_valid());

        let offscreen = SavedWindowPlacement { x: -50_000, ..ok };
        assert!(!offscreen.is_valid());
    }

    #[test]
    fn app_state_reset_clears_session_and_confirmed_configs() {
        let mut st = AppState::default();
        st.verified_configs.insert(config_id::LOW_LATENCY);
        st.confirmed_configs
            .insert(config_id::LOW_LATENCY, vec![0x01]);
        st.confirmed_gestures.push(GestureEntry {
            gesture: GestureType::DoubleTap,
            left: None,
            right: None,
        });
        st.confirmed_noise_cycle_left = Some(NoiseCycleMask::from_raw(0x03));
        st.confirmed_noise_cycle_right = Some(NoiseCycleMask::from_raw(0x03));
        st.confirmed_noise_mode = Some(NoiseMode::Anc);
        st.confirmed_anc_level = Some(2);
        st.confirmed_transparency_level = Some(1);
        st.low_latency = true;
        st.device_image_url = Some("https://example.com/buds.png".into());

        st.reset_device_state(true);
        assert!(st.verified_configs.is_empty());
        assert!(st.confirmed_configs.is_empty());
        assert_eq!(st.confirmed_gestures, Vec::new());
        assert_eq!(st.confirmed_noise_cycle_left, None);
        assert_eq!(st.confirmed_noise_cycle_right, None);
        assert_eq!(st.confirmed_noise_mode, None);
        assert_eq!(st.confirmed_anc_level, None);
        assert_eq!(st.confirmed_transparency_level, None);
        assert!(!st.low_latency);
        assert_eq!(
            st.device_image_url.as_deref(),
            Some("https://example.com/buds.png")
        );

        st.reset_device_state(false);
        assert_eq!(st.device_image_url, None);
    }
}
