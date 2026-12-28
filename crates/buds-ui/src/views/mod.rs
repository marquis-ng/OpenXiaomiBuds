//! Native Windows 11 `WinUI` 3 views built with `windows-reactor` (`0.101.0`).

mod about;
mod app_settings;
mod audio;
mod gestures;
mod hero;
mod noise;
mod settings;

use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::bridge::{BluetoothBridge, PeerClear, SpatialSceneSync, WorkerCommand};
use crate::notify::LowBatteryTracker;
use crate::prefs::{ShortcutBinding, is_modifier_vk, vk_label};
use crate::state::{
    ActiveTab, AppMessage, AppState, BannerSeverity, ConfirmDialog, ConnectionStatus,
    DeviceImageState, SavedWindowPlacement, app_data_dir, save_last_device_id, save_ui_prefs,
};
use crate::tray::TrayController;
use buds_protocol::catalog::NoiseWearRequirement;
use buds_protocol::commands::{
    DEFAULT_CUSTOM_EQ_FREQS_HZ, DEFAULT_CUSTOM_EQ_GAIN_BOUND, MAX_DEVICE_NAME_BYTES, config_id,
    encode_set_gesture_noise_cycle_value, encode_set_gesture_value,
    parse_bluetooth_info_96k_blocked, parse_commute_mode_with_cause, parse_custom_eq,
    parse_device_name, parse_dual_sync_wear, parse_find_device, parse_firmware_versions,
    parse_gesture_noise_cycle, parse_gestures, parse_noise_level, parse_notification_volume,
    parse_scene_value, parse_serial_number, parse_spatial_audio_mode, parse_voice_detection,
    parse_wear_status,
};
use buds_protocol::models::{
    BatterySnapshot, CommuteMode, EqBand, EqPreset, GestureActionValue, GestureSide, NoiseMode,
    NotificationVolume, SpatialAudioMode, SpatialConfig, VoiceDetectionMode, WearStatus,
};
use buds_transport::{PairedDevice, PairedDeviceScan};
use windows_reactor::{
    Border, Brush, Button, ButtonStyle, Component, ComponentContext, ComponentTimer, ContentDialog,
    ContentDialogButton, ContentDialogExt, ContentDialogResult, CornerRadius, EncodedImage,
    FocusEventInfo, FontIcon, FontWeight, Grid, GridLength, HorizontalAlignment, Icon, ImageSource,
    InfoBar, InfoBarSeverity, InputModifiers, Key, KeyEventInfo, KeyedView, Orientation,
    ProgressRing, RoutedCallback, ScrollView, ScrollingContentOrientation,
    ScrollingScrollBarVisibility, StackPanel, SystemBackdrop, TextAlignment, TextBlock, TextBox,
    TextWrapping, ThemeBrush, ThemeTransition, Thickness, TitleBar, ToggleSwitch,
    VerticalAlignment, View, ViewContext, WindowConstraints, WindowPlacement, WindowVisuals, keyed,
};

const SLIDER_DRAG_SUPPRESS_WINDOW: Duration = Duration::from_millis(150);
const INFO_BANNER_AUTO_DISMISS: Duration = Duration::from_secs(4);
const BG_HOTKEY_IDLE_DISCONNECT: Duration = Duration::from_secs(5);
const AUTO_CONNECT_MIN_BACKOFF_SECS: u64 = 15;
const AUTO_CONNECT_MAX_BACKOFF_SECS: u64 = 45;
const APP_ICON_ICO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app.ico"));
const TITLEBAR_ICON_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/titlebar_icon.png"));

const SIDEBAR_WIDTH: f64 = 272.0;
pub(crate) const ICON_COL_WIDTH: f64 = 24.0;
pub(crate) const COMBOBOX_MIN_WIDTH: f64 = 156.0;

/// Distinct Segoe Fluent Icons glyphs used across the dashboard.
pub(crate) mod glyphs {
    pub const LIST: &str = "\u{E8FD}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const EARBUDS: &str = "\u{E7F6}";
    pub const SOUND: &str = "\u{E8D6}";
    pub const GESTURES: &str = "\u{E815}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const INFO: &str = "\u{E946}";
    pub const CHARGING: &str = "\u{E945}";
    pub const TRANSPARENCY: &str = "\u{E767}";
    pub const OFF: &str = "\u{E711}";
    pub const SMART_ANC: &str = "\u{F4A5}";
    pub const ADAPTIVE_ANC: &str = "\u{E9D9}";
    pub const PERSONALIZED_ANC: &str = "\u{E77B}";
    pub const EQUALIZER: &str = "\u{E9E9}";
    pub const SURROUND: &str = "\u{E7F5}";
    pub const SPATIAL: &str = "\u{F0EE}";
    pub const AUDIO_MODE: &str = "\u{E95B}";
    pub const HEAD_TRACKING: &str = "\u{E809}";
    pub const PROMPTS: &str = "\u{EA8F}";
    pub const ADAPTIVE_SOUND: &str = "\u{E9D9}";
    pub const ADAPTIVE_VOLUME: &str = "\u{E995}";
    pub const ENHANCED_SOUND: &str = "\u{E794}";
    pub const IN_EAR: &str = "\u{F270}";
    pub const AUTO_ANSWER: &str = "\u{E717}";
    pub const VOICE_DETECTION: &str = "\u{E720}";
    pub const DUAL_CONNECTION: &str = "\u{E702}";
    pub const LOW_LATENCY: &str = "\u{E7FC}";
    pub const FIND_DEVICE: &str = "\u{E721}";
    pub const RENAME: &str = "\u{E8AC}";
    pub const SPEAKER: &str = "\u{E767}";
    pub const STOP: &str = "\u{E71A}";
    pub const FEATURES: &str = "\u{E71D}";
    pub const STARTUP: &str = "\u{E770}";
    pub const EDIT: &str = "\u{E70F}";
    pub const KEYBOARD: &str = "\u{E765}";
    pub const NOTIFICATIONS: &str = "\u{EA8F}";
    pub const DELETE: &str = "\u{E74D}";
}

/// Content returned by a detail tab: either a scrollable list of cards or a vertically
/// and horizontally centered empty/disconnected state.
pub(crate) enum TabBody {
    Scrollable(Vec<KeyedView>),
    Centered(View),
}

/// Writes the embedded `app.ico` to `%LOCALAPPDATA%\OpenXiaomiBuds\app.ico` once per process
/// so `WindowVisuals::icon` can display it in the top-left titlebar corner as well as the taskbar.
fn window_icon_path() -> Option<&'static str> {
    static ICON_PATH: OnceLock<Option<String>> = OnceLock::new();
    ICON_PATH
        .get_or_init(|| {
            let dir = app_data_dir().unwrap_or_else(std::env::temp_dir);
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("app.ico");
            let needs_write =
                std::fs::read(&path).map_or(true, |existing| existing != APP_ICON_ICO);
            if needs_write && std::fs::write(&path, APP_ICON_ICO).is_err() {
                return None;
            }
            path.to_str().map(ToOwned::to_owned)
        })
        .as_deref()
}

/// Desktop page title (`28px` `SemiBold`, matching `WinUI` 3 `TitleTextBlockStyle`).
fn page_title(title: &str) -> View {
    TextBlock::new()
        .text(title)
        .font_size(28.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
        .into()
}

/// Windows 11 `3px` vertical accent selection pill used in the Devices flyout and navigation rail.
pub(crate) fn accent_pill_indicator(selected: bool, height: f64) -> Border {
    Border::new()
        .width(3.0)
        .height(height)
        .corner_radius(CornerRadius::uniform(1.5))
        .background(Brush::Theme(ThemeBrush::Accent))
        .horizontal_alignment(HorizontalAlignment::Left)
        .vertical_alignment(VerticalAlignment::Center)
        .margin(Thickness::new(2.0, 0.0, 0.0, 0.0))
        .opacity(if selected { 1.0 } else { 0.0 })
}

/// Borderless, vertically and horizontally centered empty/disconnected state for detail tabs.
pub(crate) fn empty_state(glyph: &str, title: &str, subtitle: &str) -> View {
    let mut children: Vec<View> = vec![
        FontIcon::new()
            .glyph(glyph)
            .font_size(32.0)
            .opacity(0.32)
            .horizontal_alignment(HorizontalAlignment::Center)
            .into(),
        TextBlock::new()
            .text(title)
            .font_size(16.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .opacity(0.85)
            .text_alignment(TextAlignment::Center)
            .horizontal_alignment(HorizontalAlignment::Center)
            .into(),
    ];
    if !subtitle.is_empty() {
        children.push(
            TextBlock::new()
                .text(subtitle)
                .font_size(13.0)
                .opacity(0.58)
                .text_alignment(TextAlignment::Center)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .max_width(360.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        );
    }

    StackPanel::new()
        .spacing(8.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .children(children)
        .into()
}

/// Shared page-level centered loading indicator.
pub(crate) fn loading_state(label: &str) -> View {
    StackPanel::new()
        .spacing(12.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            ProgressRing::new()
                .is_active(true)
                .width(32.0)
                .height(32.0)
                .horizontal_alignment(HorizontalAlignment::Center),
            TextBlock::new()
                .text(label)
                .font_size(14.0)
                .opacity(0.65)
                .horizontal_alignment(HorizontalAlignment::Center),
        ))
        .into()
}

/// Shared disconnected / connecting empty state (title matches Xiaomi Earbuds; subtitle uses desktop sidebar wording).
pub(crate) fn disconnected_empty_state(state: &AppState, glyph: &str) -> View {
    if state.is_connecting() {
        loading_state("Connecting…")
    } else {
        empty_state(
            glyph,
            "Earphones are disconnected",
            "Open the charging case or click Disconnected in the sidebar.",
        )
    }
}

/// Windows 11 `SettingsCard`-style row container (`4px` `ControlCornerRadius`, `16x12` padding).
pub(crate) fn settings_card(content: impl Into<View>) -> View {
    Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .background(Brush::Theme(ThemeBrush::CardBackground))
        .border_brush(Brush::Theme(ThemeBrush::CardStroke))
        .border_thickness(Thickness::uniform(1.0))
        .padding(Thickness::xy(16.0, 12.0))
        .min_height(60.0)
        .content(content)
        .into()
}

/// Keyed content row inside a [`settings_card_group`].
pub(crate) struct GroupRow {
    key: Key,
    content: View,
}

/// Constructs a keyed row for [`settings_card_group`].
pub(crate) fn group_row(key: impl Into<Key>, content: impl Into<View>) -> GroupRow {
    GroupRow {
        key: key.into(),
        content: content.into(),
    }
}

/// Windows 11 `SettingsExpander`-style grouped card container (`4px` outer corner radius,
/// `1px` `CardStroke` outer border, transparent outer background so Mica shows through the
/// `1px` `0,1,0,0` `CardStroke` top border between rows).
pub(crate) fn settings_card_group(rows: impl IntoIterator<Item = GroupRow>) -> View {
    let rows: Vec<GroupRow> = rows.into_iter().collect();
    let count = rows.len();
    let wrapped: Vec<KeyedView> = rows
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let corner_radius = match (idx == 0, idx + 1 == count) {
                (true, true) => CornerRadius::uniform(3.0),
                (true, false) => CornerRadius::new(3.0, 3.0, 0.0, 0.0),
                (false, true) => CornerRadius::new(0.0, 0.0, 3.0, 3.0),
                (false, false) => CornerRadius::uniform(0.0),
            };
            let mut row = Border::new()
                .background(Brush::Theme(ThemeBrush::CardBackground))
                .corner_radius(corner_radius)
                .padding(Thickness::xy(16.0, 12.0))
                .content(item.content);
            if count == 1 {
                row = row.min_height(58.0);
            }
            if idx > 0 {
                row = row
                    .border_brush(Brush::Theme(ThemeBrush::CardStroke))
                    .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0));
            }
            keyed(item.key, row)
        })
        .collect();

    Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .border_brush(Brush::Theme(ThemeBrush::CardStroke))
        .border_thickness(Thickness::uniform(1.0))
        .content(StackPanel::new().spacing(0.0).keyed_children(wrapped))
        .into()
}

/// Compact segmented-control track (`4px` radius, `4px` inner padding).
pub(crate) fn segmented_track(content: impl Into<View>) -> View {
    Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .background(Brush::Theme(ThemeBrush::CardBackground))
        .border_brush(Brush::Theme(ThemeBrush::CardStroke))
        .border_thickness(Thickness::uniform(1.0))
        .padding(Thickness::uniform(4.0))
        .content(content)
        .into()
}

/// Sentence-case Windows 11 Settings section header (`BodyStrong`, 14px `SemiBold`).
pub(crate) fn section_header(title: &str, is_first: bool) -> View {
    TextBlock::new()
        .text(title)
        .font_size(14.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .margin(Thickness::new(
            2.0,
            if is_first { 4.0 } else { 18.0 },
            0.0,
            4.0,
        ))
        .into()
}

/// Shared compact segment button (`Accent` when active, `Subtle` when inactive).
///
/// Keyed by `(key_prefix, active)` so `windows-reactor` mounts a fresh `Button` with its final
/// `ButtonStyle` rather than calling `SetStyle` in place (which triggers a `WinUI` 3 `ControlTemplate`
/// re-apply bug that randomly drops `ControlCornerRadius` and leaves square corners).
pub(crate) fn compact_segment_keyed(
    key_prefix: &str,
    label: &str,
    active: bool,
    enabled: bool,
    col: i32,
    on_click: impl windows_reactor::IntoUnitCallback,
) -> KeyedView {
    let btn = Button::new()
        .content(
            TextBlock::new()
                .text(label)
                .text_trimming(windows_reactor::TextTrimming::CharacterEllipsis)
                .max_lines(1),
        )
        .style(if active {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Subtle
        })
        .is_enabled(enabled)
        .min_height(32.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .grid_column(col)
        .on_click(on_click);
    keyed(format!("{key_prefix}-{active}"), btn)
}

/// Shared `SettingsCard` with a title, optional caption subtitle, and a body control/grid below.
pub(crate) fn settings_option_card(
    title: &str,
    subtitle: &str,
    enabled: bool,
    body: impl Into<View>,
) -> View {
    let mut header_items: Vec<View> = vec![
        TextBlock::new()
            .text(title)
            .font_size(14.0)
            .opacity(if enabled { 1.0 } else { 0.45 })
            .into(),
    ];
    if !subtitle.is_empty() {
        header_items.push(
            TextBlock::new()
                .text(subtitle)
                .font_size(12.0)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .opacity(if enabled { 0.65 } else { 0.38 })
                .into(),
        );
    }

    settings_card(StackPanel::new().spacing(8.0).children((
        StackPanel::new().spacing(2.0).children(header_items),
        body.into(),
    )))
}

/// Shared 3-column `SettingsCard` row: monochrome Fluent icon | Regular title + optional Caption | trailing control.
pub(crate) fn settings_icon_row(
    glyph: &str,
    title: &str,
    subtitle: &str,
    enabled: bool,
    trailing: impl Into<View>,
) -> View {
    let icon = FontIcon::new()
        .glyph(glyph)
        .font_size(18.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .opacity(if enabled { 0.85 } else { 0.35 })
        .grid_column(0);

    let mut label_children: Vec<View> = vec![
        TextBlock::new()
            .text(title)
            .font_size(14.0)
            .opacity(if enabled { 1.0 } else { 0.45 })
            .into(),
    ];
    if !subtitle.is_empty() {
        label_children.push(
            TextBlock::new()
                .text(subtitle)
                .font_size(12.0)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .opacity(if enabled { 0.65 } else { 0.38 })
                .into(),
        );
    }

    let labels = StackPanel::new()
        .spacing(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(1)
        .children(label_children);

    Grid::new()
        .columns([
            GridLength::Pixel(ICON_COL_WIDTH),
            GridLength::STAR,
            GridLength::Auto,
        ])
        .column_spacing(16.0)
        .children((icon, labels, trailing.into()))
        .into()
}

/// 2-column `SettingsCard` header without a trailing control (avoids a 16px empty column gap).
pub(crate) fn settings_icon_header(
    glyph: &str,
    title: &str,
    subtitle: &str,
    enabled: bool,
) -> View {
    let icon = FontIcon::new()
        .glyph(glyph)
        .font_size(18.0)
        .opacity(if enabled { 0.85 } else { 0.35 })
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(0);

    let mut label_children: Vec<View> = vec![
        TextBlock::new()
            .text(title)
            .font_size(14.0)
            .opacity(if enabled { 1.0 } else { 0.45 })
            .text_wrapping(TextWrapping::WrapWholeWords)
            .into(),
    ];
    if !subtitle.is_empty() {
        label_children.push(
            TextBlock::new()
                .text(subtitle)
                .font_size(12.0)
                .opacity(if enabled { 0.62 } else { 0.35 })
                .text_wrapping(TextWrapping::WrapWholeWords)
                .into(),
        );
    }

    let labels = StackPanel::new()
        .spacing(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(1)
        .children(label_children);

    Grid::new()
        .columns([GridLength::Pixel(ICON_COL_WIDTH), GridLength::STAR])
        .column_spacing(16.0)
        .children((icon, labels))
        .into()
}

/// Windows 11 `SettingsCard` toggle row: monochrome Fluent icon | Regular title + Caption | flush-right `ToggleSwitch`.
pub(crate) fn settings_toggle_row(
    glyph: &str,
    title: &str,
    subtitle: &str,
    is_on: bool,
    enabled: bool,
    on_toggled: impl windows_reactor::IntoPayloadCallback<bool>,
) -> View {
    // Override WinUI 3's default ToggleSwitchThemeMinWidth (154px) so the switch aligns flush right.
    let toggle = ToggleSwitch::new()
        .is_on(is_on)
        .is_enabled(enabled)
        .on_content("")
        .off_content("")
        .min_width(0.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(2)
        .on_toggled(on_toggled);

    settings_card(settings_icon_row(glyph, title, subtitle, enabled, toggle))
}

/// Helper to build a `SetBoolConfig` callback for a toggle row.
pub(crate) fn bool_config_callback(
    ctx: &mut ViewContext<BudsDashboard>,
    id: u16,
) -> impl windows_reactor::IntoPayloadCallback<bool> + use<> {
    ctx.callback(move |enabled| AppMessage::SetBoolConfig {
        config_id: id,
        enabled,
    })
}

pub(crate) fn default_custom_eq_bands() -> Vec<EqBand> {
    DEFAULT_CUSTOM_EQ_FREQS_HZ
        .iter()
        .map(|&freq_hz| EqBand {
            freq_hz,
            gain_db: 0,
        })
        .collect()
}

fn noise_mode_wear_warning(
    mode: NoiseMode,
    w: WearStatus,
    req: NoiseWearRequirement,
) -> Option<&'static str> {
    match (mode, req) {
        (NoiseMode::Anc, NoiseWearRequirement::BothEars) => {
            if !w.any_worn() {
                Some("Put in your earphones")
            } else if !w.both_worn() {
                Some("Put in both earphones to be able to use this feature")
            } else {
                None
            }
        }
        (NoiseMode::Anc, NoiseWearRequirement::OneEar)
        | (
            NoiseMode::Transparency,
            NoiseWearRequirement::OneEar | NoiseWearRequirement::BothEars,
        ) => (!w.any_worn()).then_some("Put in your earphones"),
        (NoiseMode::Off, _) | (_, NoiseWearRequirement::None) => None,
    }
}

type PendingOsConnUpdate = (String, Option<u64>, buds_transport::TransportKind, bool);

/// Root `WinUI` 3 dashboard component.
#[derive(Default)]
pub struct BudsDashboard {
    state: AppState,
    bridge: Option<BluetoothBridge>,
    tray: Option<TrayController>,
    low_battery_tracker: LowBatteryTracker,
    banner_timer: Option<ComponentTimer>,
    hook_timer: Option<ComponentTimer>,
    hook_attempts: u8,
    start_minimized: bool,
    in_background: bool,
    hotkey_reg_failed: bool,
    pending_hotkey_cycles: u8,
    bg_idle_timer: Option<ComponentTimer>,
    bg_idle_gen: u64,
    last_noise_drag: Option<Instant>,
    last_eq_drag: Option<Instant>,
    last_notif_vol_drag: Option<Instant>,
    last_auto_connect_at: Option<Instant>,
    auto_connect_backoff_secs: u64,
    pending_os_connect_mac: Option<u64>,
    refresh_in_flight: usize,
    pending_os_conn_updates: Vec<PendingOsConnUpdate>,
}

impl BudsDashboard {
    fn send_worker(&mut self, cmd: WorkerCommand) {
        if let Some(b) = &self.bridge {
            if matches!(cmd, WorkerCommand::RefreshDevices) {
                self.refresh_in_flight = self.refresh_in_flight.saturating_add(1);
            }
            b.send(self.state.session_generation, cmd);
        }
    }

    fn sync_tray_background(&self) {
        if let Some(tray) = &self.tray {
            let bg_needed = self.state.prefs.low_battery_notifications
                || self.state.prefs.keep_connected_in_background
                || (self.state.prefs.active_noise_shortcut().is_some() && !self.hotkey_reg_failed);
            tray.set_background_enabled(bg_needed);
            let editing_shortcut =
                matches!(self.state.pending_dialog, Some(ConfirmDialog::EditShortcut));
            tray.set_hotkey(if editing_shortcut || self.hotkey_reg_failed {
                None
            } else {
                self.state.prefs.active_noise_shortcut()
            });
        }
    }

    fn maybe_notify_low_battery(
        &mut self,
        device_key: &str,
        device_name: &str,
        battery: BatterySnapshot,
    ) {
        if self.state.prefs.low_battery_notifications {
            let image_url = self
                .state
                .device_visual_cache
                .get(device_key)
                .and_then(|c| c.image_url.clone());
            let on_activate = self.tray.as_ref().map(TrayController::show_window_callback);
            self.low_battery_tracker.evaluate(
                device_key,
                device_name,
                battery,
                window_icon_path(),
                on_activate,
                || {
                    image_url
                        .as_deref()
                        .and_then(crate::cloud::cached_image_path_for_toast)
                },
            );
        }
    }

    fn arm_bg_idle_disconnect(&mut self, ctx: &ComponentContext<Self>) {
        self.bg_idle_gen = self.bg_idle_gen.wrapping_add(1);
        let idle_gen = self.bg_idle_gen;
        self.bg_idle_timer = Some(ctx.set_timeout(
            BG_HOTKEY_IDLE_DISCONNECT,
            AppMessage::BackgroundIdleDisconnect(idle_gen),
        ));
    }

    fn cancel_bg_idle_disconnect(&mut self) {
        self.bg_idle_gen = self.bg_idle_gen.wrapping_add(1);
        self.bg_idle_timer = None;
    }

    fn can_switch_noise_mode(&self) -> bool {
        self.state.is_connected()
            && (self.state.initial_probe_done
                || self
                    .state
                    .verified_configs
                    .contains(&config_id::NOISE_LEVEL))
    }

    fn disconnect_to_idle(&mut self) {
        self.pending_hotkey_cycles = 0;
        self.cancel_bg_idle_disconnect();
        self.clear_banner();
        self.state.reset_device_state(true);
        self.state.battery = BatterySnapshot::default();
        self.state.fit_test_generation = self.state.fit_test_generation.wrapping_add(1);
        self.state.session_generation = self.state.session_generation.wrapping_add(1);
        let generation = self.state.session_generation;
        self.state.status = ConnectionStatus::Disconnected;
        self.send_worker(WorkerCommand::Disconnect { generation });
    }

    fn apply_noise_cycle_steps(&mut self, steps: u8, ctx: &ComponentContext<Self>) {
        if steps == 0 || !self.can_switch_noise_mode() {
            return;
        }
        let has_trans = self.state.supports_transparency();
        let count = if has_trans { steps % 3 } else { steps % 2 };
        if count > 0 {
            let mut next = self.state.noise_mode;
            for _ in 0..count {
                next = if has_trans {
                    match next {
                        NoiseMode::Anc => NoiseMode::Transparency,
                        NoiseMode::Transparency => NoiseMode::Off,
                        NoiseMode::Off => NoiseMode::Anc,
                    }
                } else {
                    match next {
                        NoiseMode::Anc => NoiseMode::Off,
                        NoiseMode::Off | NoiseMode::Transparency => NoiseMode::Anc,
                    }
                };
            }
            if next != self.state.noise_mode {
                self.last_noise_drag = None;
                self.state.noise_mode = next;
                self.state.commute_mode = CommuteMode::Off;
                self.send_worker(WorkerCommand::SetNoiseMode(next));
            }
        }
        if self.in_background && !self.state.prefs.keep_connected_in_background {
            self.arm_bg_idle_disconnect(ctx);
        }
    }

    fn handle_hotkey_cycle_noise(&mut self, ctx: &ComponentContext<Self>) {
        let connected_count = self
            .state
            .paired_devices
            .iter()
            .filter(|d| d.is_connected)
            .count();
        let active_audio_target = if connected_count >= 2 {
            crate::audio::default_audio_output_container_id().and_then(|cid| {
                self.state
                    .paired_devices
                    .iter()
                    .find(|d| d.is_connected && d.container_id == Some(cid))
            })
        } else {
            None
        };
        if let Some(active) = active_audio_target
            && self.state.selected_device_id.as_deref() != Some(active.id.as_str())
        {
            let dev = active.clone();
            self.pending_hotkey_cycles = 1;
            self.connect_device(dev);
            return;
        }
        if self.state.is_connected() {
            if self.can_switch_noise_mode() {
                self.apply_noise_cycle_steps(1, ctx);
            } else {
                self.pending_hotkey_cycles = self.pending_hotkey_cycles.wrapping_add(1);
            }
            return;
        }
        if self.state.is_connecting() {
            self.pending_hotkey_cycles = self.pending_hotkey_cycles.wrapping_add(1);
            return;
        }
        let selected_connected = self.state.selected_device_id.as_deref().and_then(|id| {
            self.state
                .paired_devices
                .iter()
                .find(|d| d.id == id && d.is_connected)
        });
        let target = active_audio_target
            .or(selected_connected)
            .or_else(|| self.state.paired_devices.iter().find(|d| d.is_connected))
            .or_else(|| {
                self.state
                    .selected_device_id
                    .as_deref()
                    .and_then(|id| self.state.paired_devices.iter().find(|d| d.id == id))
            })
            .cloned();
        if let Some(dev) = target {
            self.pending_hotkey_cycles = 1;
            self.connect_device(dev);
        }
    }

    fn enter_background(&mut self) {
        if self.in_background {
            return;
        }
        self.in_background = true;
        if !self.state.prefs.keep_connected_in_background {
            self.disconnect_to_idle();
        }
    }

    fn enter_foreground(&mut self) {
        if !self.in_background {
            return;
        }
        self.in_background = false;
        self.cancel_bg_idle_disconnect();
        self.auto_connect_backoff_secs = 0;
        if !self.state.is_connected() && !self.state.is_connecting() {
            self.state.auto_connect_attempted = false;
            self.send_worker(WorkerCommand::RefreshDevices);
        }
    }

    fn show_banner(
        &mut self,
        ctx: &ComponentContext<Self>,
        severity: BannerSeverity,
        message: impl Into<String>,
    ) {
        let banner_gen = self.state.set_banner(severity, message);
        self.banner_timer = if severity == BannerSeverity::Info {
            Some(ctx.set_timeout(
                INFO_BANNER_AUTO_DISMISS,
                AppMessage::AutoDismissBanner(banner_gen),
            ))
        } else {
            None
        };
    }

    fn finalize_missing_device_image(&mut self) {
        if self.state.device_image_url.is_none()
            && self.state.catalog_sync_done
            && matches!(self.state.device_image, DeviceImageState::Loading)
        {
            self.state.device_image = DeviceImageState::Unavailable;
        }
    }

    fn clear_banner(&mut self) {
        self.banner_timer = None;
        self.state.clear_banner();
    }

    fn sync_cloud_device_and_image(&mut self) {
        if let Some(url) = self.state.restore_cached_visual_for_selected() {
            self.send_worker(WorkerCommand::FetchDeviceImage { url });
        }
        if let Some(url) = self.state.refresh_cloud_device() {
            self.send_worker(WorkerCommand::FetchDeviceImage { url });
        }
        if self.state.uses_legacy_adaptive_anc()
            && self
                .state
                .verified_configs
                .contains(&config_id::NOISE_LEVEL)
        {
            self.state.auto_noise = self.state.anc_level == 3;
        }
        if (self.state.device_name.trim().is_empty() || self.state.device_name == "Xiaomi Earbuds")
            && let Some(name) = self
                .state
                .cloud_device
                .as_ref()
                .map(|d| d.name.trim())
                .filter(|n| !n.is_empty())
        {
            self.state.device_name = name.to_string();
        }
    }

    fn connect_device(&mut self, dev: PairedDevice) {
        self.cancel_bg_idle_disconnect();
        let same_device = self.state.selected_device_id.as_deref() == Some(dev.id.as_str());
        self.state.session_generation = self.state.session_generation.wrapping_add(1);
        let generation = self.state.session_generation;
        self.state.reset_device_state(same_device);
        self.state.battery = BatterySnapshot::default();
        // Match official Xiaomi Earbuds: start from the OS Bluetooth paired device name,
        // then let GET/SET 0x0008 (DEVICE_NAME) update it once connected.
        if !dev.name.trim().is_empty() {
            self.state.device_name.clone_from(&dev.name);
        } else if let Some(name) = self
            .state
            .device_visual_cache
            .get(&dev.id)
            .map(|c| c.device_name.as_str())
            .filter(|n| !n.trim().is_empty())
        {
            self.state.device_name = name.to_string();
        } else {
            self.state.device_name = "Xiaomi Earbuds".to_string();
        }
        self.state.selected_device_id = Some(dev.id.clone());
        self.state.persisted_device_id = Some(dev.id.clone());
        save_last_device_id(&dev.id);
        self.state.status = ConnectionStatus::Connecting;
        self.clear_banner();
        self.last_noise_drag = None;
        self.last_eq_drag = None;
        self.last_notif_vol_drag = None;
        self.sync_cloud_device_and_image();
        self.send_worker(WorkerCommand::Connect {
            device: dev,
            generation,
        });
    }

    fn select_and_connect(&mut self, id: &str) {
        if self.state.selected_device_id.as_deref() == Some(id)
            && (self.state.is_connected() || self.state.is_connecting())
        {
            return;
        }
        if let Some(dev) = self
            .state
            .paired_devices
            .iter()
            .find(|d| d.id == id)
            .cloned()
        {
            self.connect_device(dev);
        }
    }

    fn connect_selected_device(&mut self, ctx: &ComponentContext<Self>) {
        let selected = self
            .state
            .selected_device_id
            .as_deref()
            .and_then(|id| self.state.paired_devices.iter().find(|d| d.id == id))
            .cloned();
        if let Some(dev) = selected {
            self.connect_device(dev);
        } else {
            self.show_banner(
                ctx,
                BannerSeverity::Warning,
                "Select a paired Bluetooth device first.",
            );
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_user_action(&mut self, msg: AppMessage, ctx: &ComponentContext<Self>) {
        match msg {
            AppMessage::SelectTab(tab) => {
                // Stop active Find your earphones ringing, cancel fit tests, and dismiss transient dialogs when leaving More features.
                if self.state.active_tab == ActiveTab::Settings && tab != ActiveTab::Settings {
                    if self.state.find_ringing.is_some() {
                        self.state.find_ringing = None;
                        self.send_worker(WorkerCommand::SetFindDevice(None));
                    }
                    if self.state.fit_testing {
                        self.state.fit_testing = false;
                        self.state.fit_test_generation =
                            self.state.fit_test_generation.wrapping_add(1);
                        self.send_worker(WorkerCommand::CancelFitTest);
                    }
                    if matches!(
                        self.state.pending_dialog,
                        Some(
                            ConfirmDialog::RenameDevice
                                | ConfirmDialog::FindEarphones(_)
                                | ConfirmDialog::PersonalizedAncNeedFitTest
                                | ConfirmDialog::PersonalizedAncReuseOrRetest
                        )
                    ) {
                        self.state.pending_dialog = None;
                        self.state.rename_draft.clear();
                    }
                }
                if self.state.active_tab == ActiveTab::Sound
                    && tab != ActiveTab::Sound
                    && matches!(
                        self.state.pending_dialog,
                        Some(ConfirmDialog::ResetCustomEq)
                    )
                {
                    self.state.pending_dialog = None;
                }
                if self.state.active_tab == ActiveTab::AppSettings
                    && tab != ActiveTab::AppSettings
                    && matches!(self.state.pending_dialog, Some(ConfirmDialog::EditShortcut))
                {
                    self.state.pending_dialog = None;
                    self.state.shortcut_draft = None;
                    self.state.shortcut_draft_invalid = false;
                    self.sync_tray_background();
                }
                if self.state.active_tab != tab {
                    self.state.active_tab = tab;
                    save_ui_prefs(&self.state.ui_prefs());
                }
            }
            AppMessage::WindowPlacementChanged(placement) => {
                if placement.is_valid() && self.state.saved_window_placement != Some(placement) {
                    self.state.saved_window_placement = Some(placement);
                    save_ui_prefs(&self.state.ui_prefs());
                }
            }
            AppMessage::SetStartWithWindows(enabled) => {
                if self.state.prefs.start_with_windows == enabled {
                    return;
                }
                match crate::prefs::sync_start_with_windows(enabled) {
                    Ok(()) => {
                        self.state.prefs.start_with_windows = enabled;
                        self.state.prefs.save();
                        self.clear_banner();
                    }
                    Err(err) => {
                        self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                        self.show_banner(ctx, BannerSeverity::Error, err);
                    }
                }
            }
            AppMessage::OpenShortcutDialog => {
                self.state.shortcut_draft = self.state.prefs.active_noise_shortcut();
                self.state.shortcut_draft_invalid = false;
                self.state.pending_dialog = Some(ConfirmDialog::EditShortcut);
                self.sync_tray_background();
            }
            AppMessage::ClearShortcutDraft => {
                self.state.shortcut_draft = None;
                self.state.shortcut_draft_invalid = false;
            }
            AppMessage::ShortcutKeyPressed(info) => {
                if !matches!(self.state.pending_dialog, Some(ConfirmDialog::EditShortcut)) {
                    return;
                }
                let vk = info.key.0;
                let mut draft = ShortcutBinding {
                    win: info.modifiers.contains(InputModifiers::WINDOWS)
                        || matches!(vk, 0x5B | 0x5C),
                    ctrl: info.modifiers.contains(InputModifiers::CONTROL)
                        || matches!(vk, 0x11 | 0xA2 | 0xA3),
                    alt: info.modifiers.contains(InputModifiers::ALT)
                        || matches!(vk, 0x12 | 0xA4 | 0xA5),
                    shift: info.modifiers.contains(InputModifiers::SHIFT)
                        || matches!(vk, 0x10 | 0xA0 | 0xA1),
                    vk: if is_modifier_vk(vk) { 0 } else { vk },
                };
                if !draft.has_modifier() && matches!(vk, 0x08 | 0x2E) {
                    self.state.shortcut_draft = None;
                    self.state.shortcut_draft_invalid = false;
                } else if is_modifier_vk(vk) {
                    self.state.shortcut_draft = Some(draft);
                    self.state.shortcut_draft_invalid = false;
                } else if vk_label(vk).is_some() {
                    if draft.has_modifier() {
                        self.state.shortcut_draft = Some(draft);
                        self.state.shortcut_draft_invalid = false;
                    } else {
                        draft.vk = vk;
                        self.state.shortcut_draft = Some(draft);
                        self.state.shortcut_draft_invalid = true;
                    }
                } else {
                    self.state.shortcut_draft_invalid = true;
                }
            }
            AppMessage::SetLowBatteryNotifications(enabled) => {
                if self.state.prefs.low_battery_notifications == enabled {
                    return;
                }
                self.state.prefs.low_battery_notifications = enabled;
                if !enabled {
                    self.low_battery_tracker.clear();
                }
                self.state.prefs.save();
                self.sync_tray_background();
            }
            AppMessage::SetKeepConnectedInBackground(enabled) => {
                if self.state.prefs.keep_connected_in_background == enabled {
                    return;
                }
                self.state.prefs.keep_connected_in_background = enabled;
                self.state.prefs.save();
                self.sync_tray_background();
                if enabled {
                    self.cancel_bg_idle_disconnect();
                } else if self.in_background
                    && self.state.is_connected()
                    && self.pending_hotkey_cycles == 0
                {
                    self.arm_bg_idle_disconnect(ctx);
                }
            }
            AppMessage::HookMainWindow => {
                let hooked = self
                    .tray
                    .as_ref()
                    .is_some_and(|t| t.ensure_main_window_hooked(self.start_minimized));
                if hooked {
                    self.hook_timer = None;
                } else if self.hook_attempts < 40 {
                    self.hook_attempts = self.hook_attempts.saturating_add(1);
                    self.hook_timer = Some(
                        ctx.set_timeout(Duration::from_millis(75), AppMessage::HookMainWindow),
                    );
                } else {
                    self.hook_timer = None;
                    crate::tray::disarm_and_uncloak_fallback();
                }
            }
            AppMessage::EnteredBackground => self.enter_background(),
            AppMessage::EnteredForeground => self.enter_foreground(),
            AppMessage::HotkeyCycleNoise => self.handle_hotkey_cycle_noise(ctx),
            AppMessage::HotkeyRegistrationFailed => {
                self.hotkey_reg_failed = true;
                self.sync_tray_background();
                if !self.state.prefs.low_battery_notifications
                    && !self.state.prefs.keep_connected_in_background
                    && (self.in_background || self.start_minimized)
                {
                    self.start_minimized = false;
                    self.enter_foreground();
                    if let Some(tray) = &self.tray {
                        (tray.show_window_callback())();
                    }
                }
                let label = self
                    .state
                    .prefs
                    .active_noise_shortcut()
                    .map_or_else(|| "shortcut".to_string(), ShortcutBinding::label);
                self.show_banner(
                    ctx,
                    BannerSeverity::Warning,
                    format!(
                        "Could not register {label} — another app may already be using this shortcut."
                    ),
                );
            }
            AppMessage::BackgroundIdleDisconnect(idle_gen) => {
                if idle_gen == self.bg_idle_gen
                    && self.in_background
                    && !self.state.prefs.keep_connected_in_background
                    && self.pending_hotkey_cycles == 0
                {
                    self.disconnect_to_idle();
                }
            }
            AppMessage::ClearCache => {
                self.send_worker(WorkerCommand::ClearCache);
            }
            AppMessage::CacheCleared(Ok(())) => {
                self.state.device_visual_cache.clear();
                self.state.cloud_catalog = None;
                self.state.catalog_sync_done = false;
                self.state.cloud_device = None;
                self.state.device_image_url = None;
                self.state.device_image = DeviceImageState::Loading;
                if !self.state.is_connected() {
                    self.state.vid_pid = None;
                    self.state.color_type = None;
                    self.state.firmware_left = None;
                    self.state.firmware_right = None;
                    self.state.serial_number = None;
                }
                self.show_banner(ctx, BannerSeverity::Info, "Cached product data cleared.");
            }
            AppMessage::CacheCleared(Err(err)) => {
                self.show_banner(ctx, BannerSeverity::Error, err);
            }
            AppMessage::DismissBanner => self.clear_banner(),
            AppMessage::AutoDismissBanner(banner_gen) => {
                if self.state.banner_generation == banner_gen {
                    self.clear_banner();
                }
            }
            AppMessage::RefreshDevices => {
                self.clear_banner();
                self.auto_connect_backoff_secs = 0;
                if self.state.show_retry_controls() {
                    self.state.auto_connect_attempted = false;
                }
                self.send_worker(WorkerCommand::RefreshDevices);
            }
            AppMessage::SelectDevice(id) => self.select_and_connect(&id),
            AppMessage::ConnectClicked => self.connect_selected_device(ctx),
            AppMessage::SetNoiseMode(mode) => {
                if !self.can_switch_noise_mode()
                    || mode == self.state.noise_mode
                    || (mode == NoiseMode::Transparency && !self.state.supports_transparency())
                {
                    return;
                }
                if let Some(warning) = self.state.wear_status.and_then(|w| {
                    noise_mode_wear_warning(mode, w, self.state.noise_wear_requirement())
                }) {
                    self.show_banner(ctx, BannerSeverity::Warning, warning);
                    return;
                }
                self.last_noise_drag = None;
                self.state.noise_mode = mode;
                if self.state.commute_mode == CommuteMode::Off {
                    self.clear_banner();
                } else {
                    self.state.commute_mode = CommuteMode::Off;
                    self.show_banner(
                        ctx,
                        BannerSeverity::Info,
                        "Noise cancellation mode changed. Immersive commute is off.",
                    );
                }
                self.send_worker(WorkerCommand::SetNoiseMode(mode));
            }
            AppMessage::SetNoiseLevel(level) => {
                let mode = self.state.noise_mode;
                if !self.state.can_write_config(config_id::NOISE_LEVEL)
                    || mode == NoiseMode::Off
                    || (mode == NoiseMode::Anc
                        && (self.state.smart_denoise || self.state.auto_noise))
                    || level == self.state.active_noise_level()
                {
                    return;
                }
                self.last_noise_drag = Some(Instant::now());
                self.state.set_noise_level_for_mode(mode, level);
                self.clear_banner();
                self.send_worker(WorkerCommand::SetNoiseLevel { mode, level });
            }
            AppMessage::SetBoolConfig {
                config_id: id,
                enabled,
            } => {
                let is_legacy_auto_noise =
                    id == config_id::AUTO_NOISE && self.state.uses_legacy_adaptive_anc();
                let write_gate = if is_legacy_auto_noise {
                    config_id::NOISE_LEVEL
                } else {
                    id
                };
                if !self.state.can_write_config(write_gate) {
                    return;
                }
                // APK `NoiseReductionView`: turning Personalized ANC on shows a fit-test
                // confirmation dialog when the device supports ear-canal fit testing (`3013`),
                // keeping the switch OFF until confirmed.
                if id == config_id::PERSONALIZED_ANC
                    && enabled
                    && self
                        .state
                        .cloud_device
                        .as_ref()
                        .is_some_and(|d| d.has_function(3013))
                {
                    if self.state.personalized_anc {
                        return;
                    }
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.state.pending_dialog = Some(if self.state.ear_canal_detection_exist {
                        ConfirmDialog::PersonalizedAncReuseOrRetest
                    } else {
                        ConfirmDialog::PersonalizedAncNeedFitTest
                    });
                    return;
                }
                let Some(slot) = self.state.bool_config_mut(id) else {
                    return;
                };
                if *slot == enabled {
                    return;
                }
                *slot = enabled;
                let clear_peer =
                    if enabled && id == config_id::SMART_DENOISE && self.state.auto_noise {
                        self.state.auto_noise = false;
                        if self.state.uses_legacy_adaptive_anc() {
                            let off_level = self.state.legacy_adaptive_anc_off_level();
                            self.state
                                .set_noise_level_for_mode(NoiseMode::Anc, off_level);
                            Some(PeerClear::LegacyAutoNoise { off_level })
                        } else {
                            self.state
                                .can_write_config(config_id::AUTO_NOISE)
                                .then_some(PeerClear::Config(config_id::AUTO_NOISE))
                        }
                    } else if enabled && id == config_id::AUTO_NOISE && self.state.smart_denoise {
                        self.state.smart_denoise = false;
                        self.state
                            .can_write_config(config_id::SMART_DENOISE)
                            .then_some(PeerClear::Config(config_id::SMART_DENOISE))
                    } else {
                        None
                    };
                self.clear_banner();
                if is_legacy_auto_noise {
                    // APK `NoiseReductionVM.setAutoNoise()` toggles legacy Adaptive ANC via
                    // `0x0B` level `3` (on) / `2` (for 1002) or `5` (off) instead of `0x0025`.
                    let off_level = self.state.legacy_adaptive_anc_off_level();
                    let level = if enabled { 3 } else { off_level };
                    self.state.set_noise_level_for_mode(NoiseMode::Anc, level);
                    self.last_noise_drag = None;
                    self.send_worker(WorkerCommand::SetLegacyAutoNoise {
                        enabled,
                        off_level,
                        clear_peer,
                    });
                } else {
                    self.send_worker(WorkerCommand::WriteConfig {
                        config_id: id,
                        value: vec![u8::from(enabled)],
                        clear_peer,
                    });
                }
            }
            AppMessage::SetCommuteMode(mode) => {
                if !self.state.can_write_config(config_id::COMMUTING_IMMERSE)
                    || mode == self.state.commute_mode
                {
                    return;
                }
                if mode != CommuteMode::Off
                    && self.state.wear_status.is_some_and(|w| !w.both_worn())
                {
                    self.show_banner(
                        ctx,
                        BannerSeverity::Warning,
                        "Put in both earphones and try again",
                    );
                    return;
                }
                self.state.commute_mode = mode;
                if mode == CommuteMode::Off {
                    self.clear_banner();
                } else {
                    self.show_banner(
                        ctx,
                        BannerSeverity::Info,
                        "Playing music will pause Immersive commute. It will resume once music is paused.",
                    );
                }
                self.send_worker(WorkerCommand::SetCommuteMode(mode));
            }
            AppMessage::SetNotificationVolume(level) => {
                if !self.state.can_write_config(config_id::NOTIFICATION_VOLUME) {
                    return;
                }
                let mut vol = self.state.notification_volume.unwrap_or_default();
                let clamped = level.clamp(vol.min, vol.max);
                if vol.current == clamped {
                    return;
                }
                vol.current = clamped;
                self.state.notification_volume = Some(vol);
                self.last_notif_vol_drag = Some(Instant::now());
                self.clear_banner();
                self.send_worker(WorkerCommand::SetNotificationVolume(clamped));
            }
            AppMessage::SetVoiceDetection(mode) => {
                if !self.state.can_write_config(config_id::VOICE_DETECTION)
                    || mode == self.state.voice_detection
                {
                    return;
                }
                // APK blocks enabling Voice Detection when only a single earbud is worn.
                if mode != VoiceDetectionMode::Off
                    && self
                        .state
                        .wear_status
                        .is_some_and(|w| w.any_worn() && !w.both_worn())
                {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.show_banner(
                        ctx,
                        BannerSeverity::Warning,
                        "Put in both earphones to be able to use this feature",
                    );
                    return;
                }
                self.state.voice_detection = mode;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetVoiceDetection(mode));
            }
            AppMessage::SetEqPreset(_)
            | AppMessage::SetCustomEqBand { .. }
            | AppMessage::RequestResetCustomEq
            | AppMessage::ResetCustomEq
            | AppMessage::SetSpatialAudio(_)
            | AppMessage::SetSpatialAudioMode(_)
            | AppMessage::SetHeadTracking(_)
            | AppMessage::SetVirtualSurround(_)
            | AppMessage::SetScene(_) => self.handle_audio_action(&msg, ctx),
            AppMessage::SelectGestureSide(side) => {
                self.state.active_gesture_side = side;
            }
            AppMessage::SetGesture { .. } | AppMessage::SetNoiseCycleMode { .. } => {
                self.handle_gesture_action(&msg, ctx);
            }
            AppMessage::SetWearDetection(enabled) => {
                if !self.state.is_connected()
                    || !self.state.wear_detection_supported
                    || enabled == self.state.wear_detection
                {
                    return;
                }
                self.state.wear_detection = enabled;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetWearDetection(enabled));
            }
            AppMessage::SetFindExpanded(expanded) => {
                self.state.find_expanded = expanded;
            }
            AppMessage::RequestFindDevice(target) => {
                if !self.state.is_connected() {
                    return;
                }
                if self.state.find_ringing == Some(target) {
                    self.state.find_ringing = None;
                    self.clear_banner();
                    self.send_worker(WorkerCommand::SetFindDevice(None));
                    return;
                }
                // Match APK `FindDeviceFragment.onClickListener`: stop any currently ringing target
                // immediately before running the wear check / warning dialog for the new target.
                if self.state.find_ringing.is_some() {
                    self.state.find_ringing = None;
                    self.send_worker(WorkerCommand::SetFindDevice(None));
                }
                // Match FindDeviceFragment: only warn when the target earphone is worn (or wear status is unknown).
                if self
                    .state
                    .wear_status
                    .is_none_or(|w| w.is_target_worn(target))
                {
                    self.state.pending_dialog = Some(ConfirmDialog::FindEarphones(target));
                } else {
                    self.state.find_expanded = true;
                    self.state.find_ringing = Some(target);
                    self.clear_banner();
                    self.send_worker(WorkerCommand::SetFindDevice(Some(target)));
                }
            }
            AppMessage::StartFitTest => {
                let Some(kind) = self.state.fit_test_kind() else {
                    return;
                };
                if self.state.fit_testing {
                    return;
                }
                self.state.fit_test_generation = self.state.fit_test_generation.wrapping_add(1);
                let fit_gen = self.state.fit_test_generation;
                self.state.fit_testing = true;
                self.state.fit_result = None;
                self.clear_banner();
                self.send_worker(WorkerCommand::StartFitTest { kind, fit_gen });
            }
            AppMessage::CancelFitTest => {
                if !self.state.fit_testing {
                    return;
                }
                self.state.fit_test_generation = self.state.fit_test_generation.wrapping_add(1);
                self.state.fit_testing = false;
                self.send_worker(WorkerCommand::CancelFitTest);
            }
            AppMessage::StartRenameDevice => {
                if !self.state.supports_rename() || self.state.rename_in_flight {
                    return;
                }
                self.state.rename_draft.clone_from(&self.state.device_name);
                self.state.pending_dialog = Some(ConfirmDialog::RenameDevice);
            }
            AppMessage::RenameDraftChanged(draft) => {
                self.state.rename_draft = draft;
            }
            AppMessage::DialogClosed(result) => {
                let Some(dialog) = self.state.pending_dialog.take() else {
                    return;
                };
                if matches!(dialog, ConfirmDialog::EditShortcut) {
                    if result == ContentDialogResult::Primary {
                        match self.state.shortcut_draft {
                            None => {
                                self.state.prefs.noise_shortcut = None;
                                self.hotkey_reg_failed = false;
                                self.state.prefs.save();
                                self.clear_banner();
                            }
                            Some(binding) if binding.is_valid() => {
                                self.state.prefs.noise_shortcut = Some(binding);
                                self.hotkey_reg_failed = false;
                                self.state.prefs.save();
                                self.clear_banner();
                            }
                            _ => {}
                        }
                    }
                    self.state.shortcut_draft = None;
                    self.state.shortcut_draft_invalid = false;
                    self.sync_tray_background();
                    return;
                }
                if result == ContentDialogResult::Secondary
                    && matches!(dialog, ConfirmDialog::PersonalizedAncReuseOrRetest)
                {
                    if self.state.is_connected() {
                        self.state.active_tab = ActiveTab::Settings;
                        save_ui_prefs(&self.state.ui_prefs());
                    }
                    return;
                }
                if result != ContentDialogResult::Primary {
                    if matches!(dialog, ConfirmDialog::RenameDevice) {
                        self.state.rename_draft.clear();
                    }
                    return;
                }
                if !self.state.is_connected() {
                    self.state.rename_draft.clear();
                    return;
                }
                match dialog {
                    ConfirmDialog::FindEarphones(target) => {
                        self.state.find_expanded = true;
                        self.state.find_ringing = Some(target);
                        self.clear_banner();
                        self.send_worker(WorkerCommand::SetFindDevice(Some(target)));
                    }
                    ConfirmDialog::ResetCustomEq => {
                        self.handle_audio_action(&AppMessage::ResetCustomEq, ctx);
                    }
                    ConfirmDialog::RenameDevice => {
                        self.submit_rename_device();
                    }
                    ConfirmDialog::PersonalizedAncNeedFitTest => {
                        self.state.active_tab = ActiveTab::Settings;
                        save_ui_prefs(&self.state.ui_prefs());
                    }
                    ConfirmDialog::PersonalizedAncReuseOrRetest => {
                        if self.state.can_write_config(config_id::PERSONALIZED_ANC) {
                            self.state.personalized_anc = true;
                            self.clear_banner();
                            self.send_worker(WorkerCommand::WriteConfig {
                                config_id: config_id::PERSONALIZED_ANC,
                                value: vec![1],
                                clear_peer: None,
                            });
                        }
                    }
                    ConfirmDialog::EditShortcut => {}
                }
            }
            _ => {}
        }
    }

    fn submit_rename_device(&mut self) {
        if !self.state.supports_rename() || self.state.rename_in_flight {
            self.state.rename_draft.clear();
            return;
        }
        let trimmed = self.state.rename_draft.trim().to_string();
        self.state.rename_draft.clear();
        if trimmed.is_empty()
            || trimmed.len() > MAX_DEVICE_NAME_BYTES
            || trimmed.contains('\0')
            || trimmed == self.state.device_name
        {
            return;
        }
        let previous_name = self.state.device_name.clone();
        self.state.rename_in_flight = true;
        self.clear_banner();
        self.send_worker(WorkerCommand::RenameDevice {
            name: trimmed,
            previous_name,
        });
    }

    fn handle_gesture_action(&mut self, msg: &AppMessage, ctx: &ComponentContext<Self>) {
        match *msg {
            AppMessage::SetGesture {
                gesture,
                side,
                action,
            } => {
                if !self.state.can_write_config(config_id::GESTURE_REMAP) {
                    return;
                }
                let Some(entry) = self
                    .state
                    .gestures
                    .iter_mut()
                    .find(|e| e.gesture == gesture)
                else {
                    return;
                };
                if entry.action_for(side).map(GestureActionValue::as_u8) == Some(action) {
                    return;
                }
                let (left, right) = match side {
                    GestureSide::Left => (Some(action), None),
                    GestureSide::Right => (None, Some(action)),
                };
                let Ok(value) = encode_set_gesture_value(gesture, left, right) else {
                    return;
                };
                entry.set_action(side, GestureActionValue::from_u8(action));
                self.clear_banner();
                self.send_worker(WorkerCommand::WriteConfig {
                    config_id: config_id::GESTURE_REMAP,
                    value,
                    clear_peer: None,
                });
            }
            AppMessage::SetNoiseCycleMode {
                side,
                mode,
                enabled,
            } => {
                if !self.state.can_write_config(config_id::GESTURE_NOISE_CYCLE) {
                    return;
                }
                let current = match side {
                    GestureSide::Left => self.state.noise_cycle_left,
                    GestureSide::Right => self.state.noise_cycle_right,
                };
                let Some(current) = current else {
                    return;
                };
                let next = current.with_mode(mode, enabled);
                if next.raw() == current.raw() {
                    return;
                }
                if next.enabled_count() < 2 {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.show_banner(ctx, BannerSeverity::Warning, "Select at least two options");
                    return;
                }
                let (left, right) = match side {
                    GestureSide::Left => (Some(next), None),
                    GestureSide::Right => (None, Some(next)),
                };
                let Ok(value) = encode_set_gesture_noise_cycle_value(left, right) else {
                    return;
                };
                match side {
                    GestureSide::Left => self.state.noise_cycle_left = Some(next),
                    GestureSide::Right => self.state.noise_cycle_right = Some(next),
                }
                self.clear_banner();
                self.send_worker(WorkerCommand::WriteConfig {
                    config_id: config_id::GESTURE_NOISE_CYCLE,
                    value,
                    clear_peer: None,
                });
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_audio_action(&mut self, msg: &AppMessage, ctx: &ComponentContext<Self>) {
        if !self.state.is_connected() {
            return;
        }
        match msg {
            AppMessage::SetEqPreset(preset) => {
                let preset = *preset;
                let same_preset = preset == self.state.eq_preset
                    || (preset == EqPreset::Balanced
                        && self.state.eq_preset == EqPreset::BalancedAlt);
                if !self.state.can_write_config(config_id::EQ_PRESET)
                    || (self.state.spatial.spatial_enabled() && self.state.spatial_blocks_eq())
                    || same_preset
                {
                    return;
                }
                self.last_eq_drag = None;
                self.state.eq_preset = preset;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetEqPreset(preset));
            }
            AppMessage::SetCustomEqBand { index, gain_db } => {
                if !self.state.can_edit_custom_eq() {
                    return;
                }
                let (index, gain_db) = (*index, *gain_db);
                let Some(eq) = self.state.custom_eq.as_mut() else {
                    return;
                };
                if eq.bands.is_empty() {
                    eq.bands = default_custom_eq_bands();
                }
                let bound = i8::try_from(eq.gain_bound)
                    .unwrap_or(i8::try_from(DEFAULT_CUSTOM_EQ_GAIN_BOUND).unwrap_or(10));
                let clamped = gain_db.clamp(-bound, bound);
                let Some(band) = eq.bands.get_mut(index) else {
                    return;
                };
                if band.gain_db == clamped {
                    return;
                }
                band.gain_db = clamped;
                let bands = eq.bands.clone();
                self.last_eq_drag = Some(Instant::now());
                self.clear_banner();
                self.send_worker(WorkerCommand::PreviewCustomEq(bands));
            }
            AppMessage::RequestResetCustomEq => {
                if !self.state.can_edit_custom_eq() {
                    return;
                }
                self.state.pending_dialog = Some(ConfirmDialog::ResetCustomEq);
            }
            AppMessage::ResetCustomEq => {
                if !self.state.can_edit_custom_eq() {
                    return;
                }
                self.last_eq_drag = None;
                if let Some(eq) = self.state.custom_eq.as_mut() {
                    for band in &mut eq.bands {
                        band.gain_db = 0;
                    }
                }
                self.clear_banner();
                self.send_worker(WorkerCommand::ResetCustomEq);
            }
            AppMessage::SetSpatialAudio(enabled) => {
                let enabled = *enabled;
                if !self.state.can_write_config(config_id::SPATIAL_AUDIO)
                    || enabled == self.state.spatial.spatial_enabled()
                {
                    return;
                }
                if enabled && self.state.is_96k_blocked_for_device() {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.show_banner(
                        ctx,
                        BannerSeverity::Warning,
                        "Dimensional audio isn't supported by this encoding format",
                    );
                    return;
                }
                let next = self.state.spatial.with_spatial_enabled(enabled);
                self.state.spatial = next;
                let scene = if enabled {
                    if self.state.spatial_audio_mode == SpatialAudioMode::Xiaomi
                        && self.state.can_write_config(config_id::SCENE_RENDERING)
                        && self.state.scene.is_none()
                    {
                        SpatialSceneSync::Activate(None)
                    } else {
                        SpatialSceneSync::Unchanged
                    }
                } else {
                    self.state.scene = None;
                    SpatialSceneSync::Clear
                };
                self.clear_banner();
                self.send_worker(WorkerCommand::SetSpatial {
                    config: next,
                    scene,
                    check_96k_block: enabled && self.state.spatial_blocked_by_96k(),
                });
            }
            AppMessage::SetSpatialAudioMode(mode) => {
                let mode = *mode;
                if !self
                    .state
                    .can_write_config(config_id::DOLBY_AUDIO_SPATIAL_MODE)
                    || mode == self.state.spatial_audio_mode
                {
                    return;
                }
                self.state.spatial_audio_mode = mode;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetSpatialAudioMode(mode));
            }
            AppMessage::SetHeadTracking(enabled) => {
                let enabled = *enabled;
                if enabled == self.state.spatial.head_tracking_enabled() {
                    return;
                }
                if !self.state.supports_head_tracking()
                    || !self.state.spatial.spatial_enabled()
                    || self.state.spatial_audio_mode != SpatialAudioMode::Xiaomi
                {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    return;
                }
                let next = self.state.spatial.with_head_tracking(enabled);
                self.state.spatial = next;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetSpatial {
                    config: next,
                    scene: SpatialSceneSync::Unchanged,
                    check_96k_block: false,
                });
            }
            AppMessage::SetVirtualSurround(enabled) => {
                let enabled = *enabled;
                if !self.state.can_write_config(config_id::VIRTUAL_SURROUND)
                    || enabled == self.state.virtual_surround
                {
                    return;
                }
                self.state.virtual_surround = enabled;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetVirtualSurround(enabled));
            }
            AppMessage::SetScene(scene) => {
                let scene = *scene;
                if !self.state.can_write_config(config_id::SCENE_RENDERING)
                    || !self.state.spatial.spatial_enabled()
                    || self.state.spatial_audio_mode != SpatialAudioMode::Xiaomi
                    || scene == self.state.scene
                {
                    return;
                }
                self.state.scene = scene;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetScene(scene));
            }
            _ => {}
        }
    }

    fn apply_pending_os_conn_updates(&mut self, list: &mut [PairedDevice]) {
        self.refresh_in_flight = self.refresh_in_flight.saturating_sub(1);
        let pending = if self.refresh_in_flight == 0 {
            std::mem::take(&mut self.pending_os_conn_updates)
        } else {
            self.pending_os_conn_updates.clone()
        };
        for (device_id, mac_address, transport, connected) in pending {
            for dev in &mut *list {
                let is_match = dev.id == device_id
                    || mac_address
                        .is_some_and(|m| dev.edr_address == Some(m) || dev.ble_address == Some(m));
                if is_match {
                    dev.set_endpoint_connected(transport, connected);
                }
            }
        }
    }

    fn on_devices_loaded(&mut self, scan: PairedDeviceScan) {
        let mut list = merge_partial_device_scan(&self.state.paired_devices, scan);
        self.apply_pending_os_conn_updates(&mut list);
        self.state.paired_devices = list;
        let still_exists = self
            .state
            .selected_device_id
            .as_deref()
            .is_some_and(|id| self.state.paired_devices.iter().any(|d| d.id == id));
        if !still_exists && !self.state.is_connected() && !self.state.is_connecting() {
            let persisted = self.state.persisted_device_id.as_deref();
            let preferred = persisted
                .and_then(|pid| {
                    self.state
                        .paired_devices
                        .iter()
                        .find(|d| d.id == pid && d.is_connected)
                })
                .or_else(|| self.state.paired_devices.iter().find(|d| d.is_connected))
                .or_else(|| {
                    persisted.and_then(|pid| self.state.paired_devices.iter().find(|d| d.id == pid))
                })
                .or_else(|| self.state.paired_devices.first());
            let next_id = preferred.map(|d| d.id.clone());
            let next_name = preferred.map(|d| d.name.clone());
            self.state.reset_device_state(false);
            self.state.battery = BatterySnapshot::default();
            self.state.selected_device_id = next_id;
            if let Some(name) = next_name {
                self.state.device_name = name;
            } else {
                self.state.device_name = "Xiaomi Earbuds".to_string();
                self.state.device_image = DeviceImageState::Unavailable;
            }
        }
        // Always couple earbud artwork to the selected device name, even before/without connection.
        self.sync_cloud_device_and_image();

        if self.in_background {
            self.pending_os_connect_mac = None;
            return;
        }

        if let Some(mac) = self.pending_os_connect_mac {
            if !self.state.is_connected() && !self.state.is_connecting() {
                if let Some(target) = self
                    .state
                    .paired_devices
                    .iter()
                    .find(|d| d.edr_address == Some(mac) || d.ble_address == Some(mac))
                    .cloned()
                {
                    self.pending_os_connect_mac = None;
                    self.state.auto_connect_attempted = true;
                    self.auto_connect_backoff_secs = 0;
                    self.last_auto_connect_at = Some(Instant::now());
                    self.connect_device(target);
                    return;
                }
                if self.refresh_in_flight > 0 {
                    // Wait for the newer refresh triggered by the OS connection event instead of
                    // falling through to auto-connect the previously selected device.
                    return;
                }
            }
            self.pending_os_connect_mac = None;
        }

        if !self.state.auto_connect_attempted && self.state.show_retry_controls() {
            if let Some(target) = self
                .state
                .selected_device_id
                .as_deref()
                .and_then(|id| self.state.paired_devices.iter().find(|d| d.id == id))
                .cloned()
            {
                self.state.auto_connect_attempted = true;
                self.last_auto_connect_at = Some(Instant::now());
                self.connect_device(target);
            } else if matches!(self.state.device_image, DeviceImageState::Loading) {
                self.state.device_image = DeviceImageState::Unavailable;
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_worker_event(&mut self, msg: AppMessage, ctx: &ComponentContext<Self>) {
        let current_gen = self.state.session_generation;
        match msg {
            AppMessage::CatalogLoaded { catalog, is_final } => {
                self.state.cloud_catalog = Some(catalog);
                if is_final {
                    self.state.catalog_sync_done = true;
                }
                self.sync_cloud_device_and_image();
            }
            AppMessage::CatalogSyncFailed => {
                self.state.catalog_sync_done = true;
                self.finalize_missing_device_image();
            }
            AppMessage::DeviceImageLoaded { url, bytes }
                if self.state.device_image_url.as_deref() == Some(url.as_str()) =>
            {
                self.state.device_image = DeviceImageState::Loaded(EncodedImage::new(bytes));
            }
            AppMessage::DeviceImageFailed { url }
                if self.state.device_image_url.as_deref() == Some(url.as_str()) =>
            {
                self.state.device_image = DeviceImageState::Unavailable;
            }
            AppMessage::DevicesLoaded(scan) => self.on_devices_loaded(scan),
            AppMessage::RefreshDevicesFailed(err) => {
                self.refresh_in_flight = self.refresh_in_flight.saturating_sub(1);
                if self.refresh_in_flight == 0 {
                    self.pending_os_conn_updates.clear();
                    self.pending_os_connect_mac = None;
                }
                self.show_banner(
                    ctx,
                    BannerSeverity::Error,
                    format!("Couldn't refresh Bluetooth devices ({err})"),
                );
            }
            AppMessage::OsDeviceConnectionChanged {
                device_id,
                mac_address,
                transport,
                connected,
            } => {
                if self.refresh_in_flight > 0 && self.pending_os_conn_updates.len() < 64 {
                    self.pending_os_conn_updates.push((
                        device_id.clone(),
                        mac_address,
                        transport,
                        connected,
                    ));
                }
                let mut matched = None;
                for dev in &mut self.state.paired_devices {
                    let is_match = dev.id == device_id
                        || mac_address.is_some_and(|m| {
                            dev.edr_address == Some(m) || dev.ble_address == Some(m)
                        });
                    if is_match {
                        dev.set_endpoint_connected(transport, connected);
                        if matched.is_none() {
                            matched = Some(dev.clone());
                        }
                    }
                }
                if !connected {
                    return;
                }
                if let Some(ref dev) = matched {
                    let is_active_session = (self.state.is_connected()
                        || self.state.is_connecting())
                        && self.state.selected_device_id.as_deref() == Some(dev.id.as_str());
                    if !is_active_session {
                        self.low_battery_tracker.on_device_reconnected(&dev.id);
                    }
                }
                if self.state.is_connected() || self.state.is_connecting() {
                    return;
                }
                if self.in_background {
                    return;
                }
                if let Some(dev) = matched {
                    self.auto_connect_backoff_secs = 0;
                    self.last_auto_connect_at = Some(Instant::now());
                    self.connect_device(dev);
                } else if mac_address.is_some() {
                    self.pending_os_connect_mac = mac_address;
                    self.send_worker(WorkerCommand::RefreshDevices);
                }
            }
            AppMessage::PassiveAdvertSeen {
                ble_address,
                edr_address,
                vendor_id,
                product_id,
                battery,
            } => {
                let matched_device: Option<(String, String)> = self
                    .state
                    .paired_devices
                    .iter()
                    .find(|d| {
                        d.ble_address == Some(ble_address)
                            || d.edr_address == Some(ble_address)
                            || edr_address.is_some_and(|edr| {
                                d.edr_address == Some(edr) || d.ble_address == Some(edr)
                            })
                    })
                    .map(|d| (d.id.clone(), d.name.clone()))
                    .or_else(|| {
                        if self.state.matches_selected_address(ble_address) {
                            self.state
                                .selected_device_id
                                .clone()
                                .map(|id| (id, self.state.device_name.clone()))
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        // Many Xiaomi/Redmi buds broadcast `0xFD2D` from a rotating RPA BLE
                        // address when the case opens; fall back to a unique paired-device
                        // `(vid, pid)` match across `device_cache.json` and `cloud_catalog`.
                        if vendor_id == 0 || product_id == 0 {
                            return None;
                        }
                        let adv_cloud = self
                            .state
                            .cloud_catalog
                            .as_ref()
                            .and_then(|cat| cat.find_by_vid_pid(vendor_id, product_id));
                        let mut matches = self.state.paired_devices.iter().filter(|d| {
                            let cache_match =
                                self.state.device_visual_cache.get(&d.id).is_some_and(|c| {
                                    c.vid == Some(vendor_id) && c.pid == Some(product_id)
                                });
                            let catalog_match = adv_cloud.is_some_and(|adv_dev| {
                                self.state
                                    .cloud_catalog
                                    .as_ref()
                                    .and_then(|cat| cat.find_by_name(&d.name))
                                    .is_some_and(|cand| {
                                        cand.vid.eq_ignore_ascii_case(&adv_dev.vid)
                                            && cand.pid.eq_ignore_ascii_case(&adv_dev.pid)
                                    })
                            });
                            cache_match || catalog_match
                        });
                        let first = matches.next()?;
                        if matches.next().is_some() {
                            return None;
                        }
                        Some((first.id.clone(), first.name.clone()))
                    });

                let has_battery = battery.left.percent.is_some()
                    || battery.right.percent.is_some()
                    || battery.case.percent.is_some();

                let is_active_connected_device = self.state.is_connected()
                    && matched_device.as_ref().is_some_and(|(id, _)| {
                        self.state.selected_device_id.as_deref() == Some(id.as_str())
                    });
                if !is_active_connected_device
                    && has_battery
                    && let Some((ref key, ref name)) = matched_device
                {
                    self.low_battery_tracker.on_device_reconnected(key);
                    self.maybe_notify_low_battery(key, name, battery);
                }

                let matches_selected = self.state.matches_selected_address(ble_address)
                    || matched_device.as_ref().is_some_and(|(id, _)| {
                        self.state.selected_device_id.as_deref() == Some(id.as_str())
                    });

                if !self.state.is_connected() && matches_selected {
                    let cooldown_elapsed = self.last_auto_connect_at.is_none_or(|t| {
                        t.elapsed() >= Duration::from_secs(self.auto_connect_backoff_secs)
                    });
                    if !self.in_background
                        && !self.state.is_connecting()
                        && cooldown_elapsed
                        && let Some(dev) = self
                            .state
                            .selected_device_id
                            .as_deref()
                            .and_then(|id| self.state.paired_devices.iter().find(|d| d.id == id))
                            .cloned()
                    {
                        self.last_auto_connect_at = Some(Instant::now());
                        self.connect_device(dev);
                    }
                }
            }
            AppMessage::SessionConnected {
                generation,
                transport,
                vid,
                pid,
                color_type,
                battery,
            } if generation == current_gen => {
                self.auto_connect_backoff_secs = 0;
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                self.state.reset_device_state(true);
                self.state.status = ConnectionStatus::Connected(transport);
                if let Some(sel_id) = self.state.selected_device_id.as_deref() {
                    for dev in &mut self.state.paired_devices {
                        if dev.id == sel_id {
                            dev.set_endpoint_connected(transport, true);
                        }
                    }
                }
                self.clear_banner();
                if color_type.is_some() {
                    self.state.color_type = color_type;
                }
                if let (Some(v), Some(p)) = (vid, pid) {
                    self.state.vid_pid = Some((v, p));
                }
                self.sync_cloud_device_and_image();
                if (self.state.device_name.trim().is_empty()
                    || self.state.device_name == "Xiaomi Earbuds")
                    && let Some(name) = self
                        .state
                        .cloud_device
                        .as_ref()
                        .map(|d| d.name.trim())
                        .filter(|n| !n.is_empty())
                {
                    self.state.device_name = name.to_string();
                }
                if let Some(bat) = battery {
                    self.state.battery = bat;
                    if let Some(key) = self.state.selected_device_id.clone() {
                        let name = self.state.device_name.clone();
                        self.maybe_notify_low_battery(&key, &name, bat);
                    }
                }
                if self.in_background
                    && !self.state.prefs.keep_connected_in_background
                    && self.pending_hotkey_cycles > 0
                {
                    self.arm_bg_idle_disconnect(ctx);
                }
            }
            AppMessage::RunInfoLoaded {
                generation,
                wear_detection,
                anc_mode,
                edr_address,
                ble_address,
            } if generation == current_gen => {
                if let Some(wear) = wear_detection {
                    self.state.wear_detection_supported = true;
                    self.state.wear_detection = wear;
                } else if !self.state.initial_probe_done {
                    self.state.wear_detection_supported = false;
                }
                if let Some(mode) = anc_mode {
                    self.state.noise_mode = mode;
                    if self.state.confirmed_noise_mode.is_none() {
                        self.state.confirmed_noise_mode = Some(mode);
                    }
                    if self.pending_hotkey_cycles > 0 && self.can_switch_noise_mode() {
                        let steps = std::mem::take(&mut self.pending_hotkey_cycles);
                        self.apply_noise_cycle_steps(steps, ctx);
                    }
                }
                if let Some(edr) = edr_address {
                    self.state.edr_address = Some(edr);
                }
                if let Some(ble) = ble_address {
                    self.state.ble_address = Some(ble);
                }
            }
            AppMessage::NoiseModeUpdated { generation, mode } if generation == current_gen => {
                if mode != self.state.noise_mode {
                    self.state.commute_mode = CommuteMode::Off;
                }
                self.state.noise_mode = mode;
                self.state.confirmed_noise_mode = Some(mode);
            }
            AppMessage::ConnectUnreachable { generation } if generation == current_gen => {
                self.state.session_generation = self.state.session_generation.wrapping_add(1);
                self.pending_hotkey_cycles = 0;
                self.auto_connect_backoff_secs = (self.auto_connect_backoff_secs
                    + AUTO_CONNECT_MIN_BACKOFF_SECS)
                    .min(AUTO_CONNECT_MAX_BACKOFF_SECS);
                self.last_auto_connect_at = Some(Instant::now());
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                self.state.status = ConnectionStatus::Disconnected;
                if !matches!(self.state.pending_dialog, Some(ConfirmDialog::EditShortcut)) {
                    self.state.pending_dialog = None;
                }
                self.clear_banner();
                self.finalize_missing_device_image();
                self.cancel_bg_idle_disconnect();
            }
            AppMessage::SessionDisconnected { generation, reason } if generation == current_gen => {
                self.state.session_generation = self.state.session_generation.wrapping_add(1);
                self.pending_hotkey_cycles = 0;
                self.cancel_bg_idle_disconnect();
                tracing::debug!(%reason, "session disconnected");
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                let prev_transport = match self.state.status {
                    ConnectionStatus::Connected(t) => Some(t),
                    _ => None,
                };
                self.state.status = ConnectionStatus::Disconnected;
                if let (Some(transport), Some(sel_id)) =
                    (prev_transport, self.state.selected_device_id.as_deref())
                {
                    for dev in &mut self.state.paired_devices {
                        if dev.id == sel_id {
                            dev.set_endpoint_connected(transport, false);
                        }
                    }
                }
                self.last_auto_connect_at = Some(Instant::now());
                self.auto_connect_backoff_secs = self
                    .auto_connect_backoff_secs
                    .max(AUTO_CONNECT_MIN_BACKOFF_SECS);
                self.clear_banner();
                self.state.reset_device_state(true);
                self.state.battery = BatterySnapshot::default();
                self.state.fit_test_generation = self.state.fit_test_generation.wrapping_add(1);
                self.finalize_missing_device_image();
            }
            AppMessage::BatteryUpdated {
                generation,
                battery,
            } if generation == current_gen => {
                self.state.battery = battery;
                if let Some(key) = self.state.selected_device_id.clone() {
                    let name = self.state.device_name.clone();
                    self.maybe_notify_low_battery(&key, &name, battery);
                }
            }
            AppMessage::ConfigUpdated {
                generation,
                config_id: id,
                value,
            } if generation == current_gen => {
                if value.is_empty() {
                    return;
                }
                self.state.verified_configs.insert(id);
                record_confirmed_config(&mut self.state, id, &value);
                let dragging_noise = self
                    .last_noise_drag
                    .is_some_and(|t| t.elapsed() < SLIDER_DRAG_SUPPRESS_WINDOW);
                let dragging_eq = self
                    .last_eq_drag
                    .is_some_and(|t| t.elapsed() < SLIDER_DRAG_SUPPRESS_WINDOW);
                let dragging_notif_vol = self
                    .last_notif_vol_drag
                    .is_some_and(|t| t.elapsed() < SLIDER_DRAG_SUPPRESS_WINDOW);
                if let Some(info_notice) = apply_config_update(
                    &mut self.state,
                    id,
                    &value,
                    dragging_noise,
                    dragging_eq,
                    dragging_notif_vol,
                ) {
                    self.show_banner(ctx, BannerSeverity::Info, info_notice);
                }
                if id == config_id::NOISE_LEVEL
                    && self.pending_hotkey_cycles > 0
                    && self.can_switch_noise_mode()
                {
                    let steps = std::mem::take(&mut self.pending_hotkey_cycles);
                    self.apply_noise_cycle_steps(steps, ctx);
                }
                if matches!(
                    id,
                    config_id::DEVICE_NAME
                        | config_id::FIRMWARE_VERSIONS
                        | config_id::SERIAL_NUMBER
                ) {
                    self.state.persist_device_cache();
                }
                if id == config_id::WEAR_STATUS
                    && let (Some(target), Some(wear)) =
                        (self.state.find_ringing, self.state.wear_status)
                    && wear.is_target_worn(target)
                {
                    self.state.find_ringing = None;
                    self.send_worker(WorkerCommand::SetFindDevice(None));
                }
            }
            AppMessage::ConfigRevert {
                generation,
                config_id: id,
            } if generation == current_gen => {
                if revert_confirmed_config(&mut self.state, id) {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.state.slider_revert_gen = self.state.slider_revert_gen.wrapping_add(1);
                }
            }
            AppMessage::InitialProbeCompleted { generation } if generation == current_gen => {
                self.state.initial_probe_done = true;
                if self.pending_hotkey_cycles > 0 {
                    let steps = std::mem::take(&mut self.pending_hotkey_cycles);
                    self.apply_noise_cycle_steps(steps, ctx);
                }
            }
            AppMessage::DeviceRenamed { generation, name } => {
                if generation != current_gen {
                    return;
                }
                self.state.rename_in_flight = false;
                self.state.device_name.clone_from(&name);
                if let Some(sel_id) = self.state.selected_device_id.as_deref() {
                    for dev in &mut self.state.paired_devices {
                        if dev.id == sel_id {
                            dev.name.clone_from(&name);
                        }
                    }
                }
                self.state.persist_device_cache();
            }
            AppMessage::DeviceRenameFailed {
                generation,
                previous_name,
                reason,
            } => {
                if generation != current_gen {
                    return;
                }
                self.state.rename_in_flight = false;
                self.state.device_name = previous_name;
                self.show_banner(ctx, BannerSeverity::Error, reason);
            }
            AppMessage::FitTestFinished {
                generation,
                fit_gen,
                result,
                message,
            } => {
                if generation != current_gen || fit_gen != self.state.fit_test_generation {
                    return;
                }
                self.state.fit_testing = false;
                if let Some(res) = result {
                    self.state.fit_result = Some(res);
                }
                if let Some(msg) = message {
                    self.show_banner(ctx, BannerSeverity::Warning, msg);
                }
            }
            AppMessage::FindDeviceFailed {
                generation,
                was_stopping,
                reason,
            } if generation == current_gen => {
                if !was_stopping {
                    self.state.find_ringing = None;
                }
                let verb = if was_stopping { "stop" } else { "start" };
                self.show_banner(
                    ctx,
                    BannerSeverity::Error,
                    format!("Find your earphones couldn't {verb} ({reason})"),
                );
            }
            AppMessage::ErrorOccurred {
                generation,
                message,
            } if generation == current_gen => {
                // Allow error-revert slider readbacks and toggle snap-backs to take effect immediately.
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                self.state.slider_revert_gen = self.state.slider_revert_gen.wrapping_add(1);
                if matches!(self.state.status, ConnectionStatus::Connecting) {
                    self.state.session_generation = self.state.session_generation.wrapping_add(1);
                    self.pending_hotkey_cycles = 0;
                    self.auto_connect_backoff_secs = (self.auto_connect_backoff_secs
                        + AUTO_CONNECT_MIN_BACKOFF_SECS)
                        .min(AUTO_CONNECT_MAX_BACKOFF_SECS);
                    self.last_auto_connect_at = Some(Instant::now());
                    self.state.status = ConnectionStatus::Error(message.clone());
                    self.finalize_missing_device_image();
                    self.cancel_bg_idle_disconnect();
                }
                self.show_banner(ctx, BannerSeverity::Error, message);
            }
            _ => {}
        }
    }
}

impl Component for BudsDashboard {
    type Input = bool;
    type Message = AppMessage;

    fn create(start_minimized: &Self::Input, ctx: &ComponentContext<Self>) -> Self {
        let start_minimized = *start_minimized;
        let completion = ctx.completion();
        let bridge_completion = completion.clone();
        let bridge = BluetoothBridge::spawn(move |msg| {
            let _ = bridge_completion.clone().complete(msg);
        });
        bridge.send(0, WorkerCommand::SyncCatalog);
        bridge.send(0, WorkerCommand::RefreshDevices);

        let mut state = AppState::default();
        let initial_bg = state.prefs.needs_background();
        let in_background = start_minimized && initial_bg;
        let icon_path = window_icon_path().map(ToOwned::to_owned);
        let initial_hotkey = state.prefs.active_noise_shortcut();
        let tray = TrayController::spawn(initial_bg, initial_hotkey, icon_path, move |msg| {
            let _ = completion.clone().complete(msg);
        });
        let hook_delay = if start_minimized {
            Duration::from_millis(10)
        } else {
            Duration::from_millis(60)
        };
        let hook_timer = Some(ctx.set_timeout(hook_delay, AppMessage::HookMainWindow));

        // If we have a cached visual for the last-used device, seed its name and start loading
        // its artwork immediately so the sidebar never waits on Bluetooth enumeration.
        if let Some(persisted_id) = state.persisted_device_id.clone()
            && let Some(cached) = state.device_visual_cache.get(&persisted_id).cloned()
        {
            if !cached.device_name.trim().is_empty() {
                state.device_name = cached.device_name;
            }
            state.selected_device_id = Some(persisted_id);
            if let Some(url) = state.restore_cached_visual_for_selected() {
                bridge.send(0, WorkerCommand::FetchDeviceImage { url });
            }
        }

        Self {
            state,
            bridge: Some(bridge),
            tray: Some(tray),
            low_battery_tracker: LowBatteryTracker::default(),
            banner_timer: None,
            hook_timer,
            hook_attempts: 0,
            start_minimized,
            in_background,
            hotkey_reg_failed: false,
            pending_hotkey_cycles: 0,
            bg_idle_timer: None,
            bg_idle_gen: 0,
            last_noise_drag: None,
            last_eq_drag: None,
            last_notif_vol_drag: None,
            last_auto_connect_at: None,
            auto_connect_backoff_secs: 0,
            pending_os_connect_mac: None,
            refresh_in_flight: 1,
            pending_os_conn_updates: Vec::new(),
        }
    }

    fn update(&mut self, msg: Self::Message, ctx: &ComponentContext<Self>) {
        match msg {
            AppMessage::ThemeChanged(is_light) => {
                self.state.is_light_theme = is_light;
            }
            AppMessage::NoOp => {}
            AppMessage::ClearInitialFocusSink => {
                self.state.initial_focus_sink_active = false;
            }
            AppMessage::CatalogLoaded { .. }
            | AppMessage::CatalogSyncFailed
            | AppMessage::DeviceImageLoaded { .. }
            | AppMessage::DeviceImageFailed { .. }
            | AppMessage::DevicesLoaded(_)
            | AppMessage::RefreshDevicesFailed(_)
            | AppMessage::OsDeviceConnectionChanged { .. }
            | AppMessage::PassiveAdvertSeen { .. }
            | AppMessage::SessionConnected { .. }
            | AppMessage::RunInfoLoaded { .. }
            | AppMessage::NoiseModeUpdated { .. }
            | AppMessage::ConnectUnreachable { .. }
            | AppMessage::SessionDisconnected { .. }
            | AppMessage::BatteryUpdated { .. }
            | AppMessage::ConfigUpdated { .. }
            | AppMessage::ConfigRevert { .. }
            | AppMessage::InitialProbeCompleted { .. }
            | AppMessage::FindDeviceFailed { .. }
            | AppMessage::DeviceRenamed { .. }
            | AppMessage::DeviceRenameFailed { .. }
            | AppMessage::FitTestFinished { .. }
            | AppMessage::ErrorOccurred { .. } => self.handle_worker_event(msg, ctx),
            other => self.handle_user_action(other, ctx),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn view(&self, _input: &Self::Input, ctx: &mut ViewContext<Self>) -> View {
        let state = &self.state;
        let mut visuals = WindowVisuals::new()
            .backdrop(SystemBackdrop::Mica)
            .client_size(920.0, 680.0)
            .constraints(WindowConstraints {
                min_width: Some(760.0),
                min_height: Some(520.0),
                ..WindowConstraints::default()
            });
        if let Some(saved) = state
            .saved_window_placement
            .filter(SavedWindowPlacement::is_valid)
        {
            visuals = visuals.initial_placement(WindowPlacement {
                x: saved.x,
                y: saved.y,
                width: saved.width,
                height: saved.height,
                maximized: saved.maximized,
            });
        }
        if let Some(icon) = window_icon_path() {
            visuals = visuals.icon(icon);
        }
        ctx.window_visuals(visuals);
        ctx.on_window_placement(ctx.callback(|p: WindowPlacement| {
            AppMessage::WindowPlacementChanged(SavedWindowPlacement {
                x: p.x,
                y: p.y,
                width: p.width,
                height: p.height,
                maximized: p.maximized,
            })
        }));

        let sidebar = hero::render_sidebar(state, ctx);
        let (tab_key, tab_title, tab_body) = match state.active_tab {
            ActiveTab::Noise => ("tab-noise", "Noise control", noise::render(state, ctx)),
            ActiveTab::Sound => ("tab-sound", "Sound", audio::render(state, ctx)),
            ActiveTab::Gestures => ("tab-gestures", "Gestures", gestures::render(state, ctx)),
            ActiveTab::Settings => (
                "tab-settings",
                "More features",
                settings::render(state, ctx),
            ),
            ActiveTab::About => ("tab-about", "About earphones", about::render(state)),
            ActiveTab::AppSettings => (
                "tab-app-settings",
                "Settings",
                app_settings::render(state, ctx),
            ),
        };

        let mut header_items: Vec<KeyedView> = vec![keyed("page-title", page_title(tab_title))];
        if let Some((severity, banner)) = &state.status_banner {
            let (bar_severity, bar_title) = match severity {
                BannerSeverity::Info => (InfoBarSeverity::Informational, "Notice"),
                BannerSeverity::Warning => (InfoBarSeverity::Warning, "Device notice"),
                BannerSeverity::Error => (InfoBarSeverity::Error, "Error"),
            };
            header_items.push(keyed(
                "status-banner",
                InfoBar::new()
                    .is_open(true)
                    .severity(bar_severity)
                    .title(bar_title)
                    .message(banner)
                    .on_closed(ctx.message(AppMessage::DismissBanner)),
            ));
        }
        let detail_header = StackPanel::new()
            .spacing(8.0)
            .grid_row(0)
            .margin(Thickness::new(28.0, 20.0, 28.0, 8.0))
            .keyed_children(header_items);

        let detail_body: View = match tab_body {
            TabBody::Scrollable(rows) => {
                // Stretch cleanly across the detail pane with uniform margins (avoiding MaxWidth + Stretch
                // directly inside ScrollView, which triggers WinUI 3 horizontal centering/clipping).
                let content = StackPanel::new()
                    .spacing(4.0)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .margin(Thickness::new(28.0, 0.0, 28.0, 28.0))
                    .keyed_children(rows);
                ScrollView::new()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .vertical_alignment(VerticalAlignment::Stretch)
                    .content_orientation(ScrollingContentOrientation::Vertical)
                    .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                    .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
                    .content(content)
                    .into()
            }
            TabBody::Centered(view) => Border::new()
                .padding(Thickness::new(28.0, 0.0, 28.0, 48.0))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_alignment(VerticalAlignment::Stretch)
                .content(view)
                .into(),
        };

        let body_key = if state.active_tab == ActiveTab::AppSettings {
            tab_key.to_string()
        } else {
            format!(
                "{tab_key}:{}",
                state.selected_device_id.as_deref().unwrap_or("")
            )
        };
        let detail_body_host = Grid::new()
            .grid_row(1)
            .children_transitions([ThemeTransition::Content])
            .keyed_children([keyed(body_key, detail_body)]);

        let detail_pane = Grid::new()
            .grid_column(1)
            .rows([GridLength::Auto, GridLength::STAR])
            .keyed_children([
                keyed("detail-header", detail_header),
                keyed("detail-body-host", detail_body_host),
            ]);

        let root = Grid::new()
            .columns([GridLength::Pixel(SIDEBAR_WIDTH), GridLength::STAR])
            .children((sidebar, detail_pane));

        ctx.window_title("OpenXiaomiBuds");

        let title_bar =
            TitleBar::new()
                .title("OpenXiaomiBuds")
                .icon(Icon::image(ImageSource::encoded(
                    EncodedImage::from_static(TITLEBAR_ICON_PNG),
                )));
        let focus_sink = Border::new()
            .width(0.0)
            .height(0.0)
            .opacity(0.0)
            .is_tab_stop(state.initial_focus_sink_active)
            .on_lost_focus(ctx.callback(|_: FocusEventInfo| AppMessage::ClearInitialFocusSink));
        let frame = Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                focus_sink,
                title_bar,
                Border::new().grid_row(1).content(root),
            ));

        let mut dialog = ContentDialog::new()
            .is_open(state.pending_dialog.is_some())
            .secondary_button_text("")
            .is_secondary_button_enabled(false)
            .close_button_text("Cancel")
            .on_closed(ctx.callback(AppMessage::DialogClosed));
        match state.pending_dialog {
            Some(ConfirmDialog::FindEarphones(_)) => {
                dialog = dialog
                    .title("High volume warning")
                    .primary_button_text("Play")
                    .is_primary_button_enabled(true)
                    .default_button(ContentDialogButton::Close)
                    .content(
                        TextBlock::new()
                            .text(
                                "Take out your earphones before continuing to avoid harming your hearing.",
                            )
                            .text_wrapping(TextWrapping::WrapWholeWords),
                    );
            }
            Some(ConfirmDialog::ResetCustomEq) => {
                dialog = dialog
                    .title("Clear parameters now?")
                    .primary_button_text("Continue")
                    .is_primary_button_enabled(true)
                    .default_button(ContentDialogButton::Close);
            }
            Some(ConfirmDialog::RenameDevice) => {
                let trimmed = state.rename_draft.trim();
                let byte_len = trimmed.len();
                let too_long = byte_len > MAX_DEVICE_NAME_BYTES;
                let can_save = !trimmed.is_empty()
                    && !too_long
                    && !trimmed.contains('\0')
                    && trimmed != state.device_name;
                let mut counter = TextBlock::new()
                    .text(format!("{byte_len}/{MAX_DEVICE_NAME_BYTES} bytes"))
                    .font_size(12.0)
                    .horizontal_alignment(HorizontalAlignment::Right);
                if too_long {
                    counter = counter.foreground(Brush::Theme(ThemeBrush::SystemCritical));
                } else {
                    counter = counter.opacity(0.6);
                }
                let input = TextBox::new()
                    .placeholder_text("Earphone name")
                    .min_width(320.0)
                    .text(&state.rename_draft)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .on_text_changed(ctx.callback(|text: Rc<str>| {
                        AppMessage::RenameDraftChanged(text.to_string())
                    }));
                dialog = dialog
                    .title("Rename earphones")
                    .primary_button_text("Save")
                    .is_primary_button_enabled(can_save)
                    .default_button(if can_save {
                        ContentDialogButton::Primary
                    } else {
                        ContentDialogButton::None
                    })
                    .content(StackPanel::new().spacing(6.0).children((input, counter)));
            }
            Some(ConfirmDialog::EditShortcut) => {
                let current = state.prefs.active_noise_shortcut();
                let draft_valid = state.shortcut_draft.is_none_or(ShortcutBinding::is_valid);
                let can_save = draft_valid && state.shortcut_draft != current;
                let has_draft = state.shortcut_draft.is_some();
                let key_pills: Vec<View> = state
                    .shortcut_draft
                    .map(ShortcutBinding::key_labels)
                    .filter(|keys| !keys.is_empty())
                    .map_or_else(
                        || {
                            vec![
                                TextBlock::new()
                                    .text("Press a shortcut…")
                                    .font_size(13.0)
                                    .opacity(0.55)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .into(),
                            ]
                        },
                        |keys| keys.iter().map(|k| app_settings::keycap_pill(k)).collect(),
                    );
                let sender = ctx.sender();
                let pills_row = StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(6.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children(key_pills);
                let capture_box = Border::new()
                    .min_width(320.0)
                    .min_height(52.0)
                    .corner_radius(CornerRadius::uniform(4.0))
                    .background(Brush::Theme(ThemeBrush::CardBackground))
                    .border_brush(Brush::Theme(if state.shortcut_draft_invalid {
                        ThemeBrush::SystemCritical
                    } else {
                        ThemeBrush::CardStroke
                    }))
                    .border_thickness(Thickness::uniform(1.0))
                    .padding(Thickness::xy(10.0, 8.0))
                    .is_tab_stop(true)
                    .on_preview_key_down(RoutedCallback::new(move |info: KeyEventInfo| {
                        // Let Escape close the dialog, Tab/Shift+Tab move focus, and Enter activate buttons.
                        if (info.key.0 == 0x1B && info.modifiers == InputModifiers::NONE)
                            || (info.key.0 == 0x09
                                && (info.modifiers == InputModifiers::NONE
                                    || info.modifiers == InputModifiers::SHIFT))
                            || (info.key.0 == 0x0D && info.modifiers == InputModifiers::NONE)
                        {
                            return false;
                        }
                        let _ = sender.send(AppMessage::ShortcutKeyPressed(info));
                        true
                    }))
                    .content(pills_row);
                let mut capture_row: Vec<View> = vec![capture_box.into()];
                if has_draft {
                    capture_row.push(
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .width(28.0)
                            .height(28.0)
                            .padding(Thickness::uniform(0.0))
                            .margin(Thickness::new(0.0, 0.0, 10.0, 0.0))
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .vertical_alignment(VerticalAlignment::Center)
                            .horizontal_content_alignment(HorizontalAlignment::Center)
                            .vertical_content_alignment(VerticalAlignment::Center)
                            .content(FontIcon::new().glyph(glyphs::OFF).font_size(11.0))
                            .on_click(ctx.message(AppMessage::ClearShortcutDraft))
                            .into(),
                    );
                }
                let mut body_items: Vec<View> = vec![
                    TextBlock::new()
                        .text("Press the keys in shortcut:")
                        .font_size(13.0)
                        .opacity(0.8)
                        .into(),
                    Grid::new().children(capture_row).into(),
                ];
                if state.shortcut_draft_invalid {
                    body_items.push(
                        TextBlock::new()
                            .text("Only shortcuts that start with Windows key, Ctrl, Alt or Shift are valid.")
                            .font_size(12.0)
                            .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                            .text_wrapping(TextWrapping::WrapWholeWords)
                            .max_width(320.0)
                            .into(),
                    );
                }
                dialog = dialog
                    .title("Cycle noise control")
                    .primary_button_text("Save")
                    .is_primary_button_enabled(can_save)
                    .secondary_button_text("")
                    .is_secondary_button_enabled(false)
                    .default_button(if can_save {
                        ContentDialogButton::Primary
                    } else {
                        ContentDialogButton::None
                    })
                    .content(StackPanel::new().spacing(10.0).children(body_items));
            }
            Some(ConfirmDialog::PersonalizedAncNeedFitTest) => {
                dialog = dialog
                    .title("Personalized noise cancellation")
                    .primary_button_text("Start")
                    .is_primary_button_enabled(true)
                    .default_button(ContentDialogButton::Primary)
                    .content(
                        TextBlock::new()
                            .text("Perform a fit test to be able to use this feature. Start now?")
                            .text_wrapping(TextWrapping::WrapWholeWords),
                    );
            }
            Some(ConfirmDialog::PersonalizedAncReuseOrRetest) => {
                dialog = dialog
                    .title("Existing fit test results")
                    .primary_button_text("Continue")
                    .is_primary_button_enabled(true)
                    .secondary_button_text("Start over")
                    .is_secondary_button_enabled(true)
                    .default_button(ContentDialogButton::Primary)
                    .content(
                        TextBlock::new()
                            .text("You've performed a fit test for personalized noise cancellation before. You can start over or continue using the existing results.")
                            .text_wrapping(TextWrapping::WrapWholeWords),
                    );
            }
            None => {
                dialog = dialog
                    .title("")
                    .is_primary_button_enabled(false)
                    .secondary_button_text("")
                    .is_secondary_button_enabled(false)
                    .default_button(ContentDialogButton::Close);
            }
        }

        frame.content_dialog(dialog)
    }
}

/// Preserves dual-mode metadata and single-transport entries from `prev` when a paired-device scan
/// partially fails (e.g., BLE enumeration times out while Classic succeeds, or vice versa).
fn merge_partial_device_scan(prev: &[PairedDevice], scan: PairedDeviceScan) -> Vec<PairedDevice> {
    if scan.ble_ok && scan.classic_ok {
        return scan.devices;
    }
    let mut merged = scan.devices;
    for old in prev {
        let existing = merged.iter_mut().find(|d| {
            d.id == old.id
                || (old.container_id.is_some() && d.container_id == old.container_id)
                || (old.ble_address.is_some()
                    && (d.ble_address == old.ble_address || d.edr_address == old.ble_address))
                || (old.edr_address.is_some()
                    && (d.edr_address == old.edr_address || d.ble_address == old.edr_address))
        });
        if let Some(d) = existing {
            if !scan.ble_ok {
                if d.ble_id.is_none()
                    && let Some(ref ble_id) = old.ble_id
                {
                    d.ble_id = Some(ble_id.clone());
                    d.id.clone_from(&old.id);
                }
                if d.ble_address.is_none() {
                    d.ble_address = old.ble_address;
                }
                d.ble_connected |= old.ble_connected;
            }
            if !scan.classic_ok {
                if d.edr_address.is_none() {
                    d.edr_address = old.edr_address;
                }
                d.edr_connected |= old.edr_connected;
            }
            if d.container_id.is_none() {
                d.container_id = old.container_id;
            }
            d.is_connected = d.ble_connected || d.edr_connected;
        } else if (!scan.ble_ok && old.ble_id.is_some())
            || (!scan.classic_ok && old.edr_address.is_some())
        {
            let mut preserved = old.clone();
            if scan.classic_ok {
                preserved.edr_address = None;
                preserved.edr_connected = false;
            }
            if scan.ble_ok {
                preserved.ble_id = None;
                preserved.ble_address = None;
                preserved.ble_connected = false;
            }
            preserved.is_connected = preserved.ble_connected || preserved.edr_connected;
            merged.push(preserved);
        }
    }
    merged.sort_by(|a, b| {
        b.is_connected
            .cmp(&a.is_connected)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    merged
}

fn canonical_confirmed_key(id: u16) -> u16 {
    if id == config_id::SPATIAL_AUDIO {
        config_id::SPATIAL_AUDIO_CONFIG
    } else {
        id
    }
}

fn record_confirmed_config(state: &mut AppState, id: u16, val: &[u8]) {
    if val.is_empty() {
        return;
    }
    match id {
        config_id::GESTURE_REMAP => {
            for entry in parse_gestures(val) {
                if let Some(existing) = state
                    .confirmed_gestures
                    .iter_mut()
                    .find(|e| e.gesture == entry.gesture)
                {
                    existing.merge_from(entry);
                } else {
                    state.confirmed_gestures.push(entry);
                }
            }
        }
        config_id::GESTURE_NOISE_CYCLE => {
            if let Some((left, right)) = parse_gesture_noise_cycle(val) {
                if let Some(l) = left {
                    state.confirmed_noise_cycle_left = Some(l);
                }
                if let Some(r) = right {
                    state.confirmed_noise_cycle_right = Some(r);
                }
            }
        }
        config_id::NOISE_LEVEL => {
            if let Some((mode, level)) = parse_noise_level(val) {
                state.confirmed_noise_mode = Some(mode);
                if let Some(lvl) = level {
                    match mode {
                        NoiseMode::Anc => state.confirmed_anc_level = Some(lvl),
                        NoiseMode::Transparency => state.confirmed_transparency_level = Some(lvl),
                        NoiseMode::Off => {}
                    }
                }
            }
        }
        _ => {
            state
                .confirmed_configs
                .insert(canonical_confirmed_key(id), val.to_vec());
        }
    }
}

fn revert_confirmed_config(state: &mut AppState, id: u16) -> bool {
    match id {
        config_id::GESTURE_REMAP => {
            if state.confirmed_gestures.is_empty() {
                return false;
            }
            state.gestures.clone_from(&state.confirmed_gestures);
            true
        }
        config_id::GESTURE_NOISE_CYCLE => {
            if state.confirmed_noise_cycle_left.is_none()
                && state.confirmed_noise_cycle_right.is_none()
            {
                return false;
            }
            state.noise_cycle_left = state.confirmed_noise_cycle_left;
            state.noise_cycle_right = state.confirmed_noise_cycle_right;
            true
        }
        config_id::NOISE_LEVEL => {
            let Some(mode) = state.confirmed_noise_mode else {
                return false;
            };
            state.noise_mode = mode;
            if let Some(anc) = state.confirmed_anc_level {
                state.anc_level = anc;
            }
            if let Some(trans) = state.confirmed_transparency_level {
                state.transparency_level = trans;
            }
            if state.uses_legacy_adaptive_anc() {
                state.auto_noise = state.anc_level == 3;
            }
            true
        }
        _ => {
            let key = canonical_confirmed_key(id);
            if let Some(prev) = state.confirmed_configs.get(&key).cloned() {
                let _ = apply_config_update(state, key, &prev, false, false, false);
                true
            } else {
                false
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn apply_config_update(
    state: &mut AppState,
    id: u16,
    val: &[u8],
    dragging_noise: bool,
    dragging_eq: bool,
    dragging_notif_vol: bool,
) -> Option<&'static str> {
    let mut notice: Option<&'static str> = None;
    match id {
        config_id::NOISE_LEVEL => {
            if let Some((mode, level)) = parse_noise_level(val) {
                let mode_changed = mode != state.noise_mode;
                if mode_changed {
                    state.commute_mode = CommuteMode::Off;
                }
                state.noise_mode = mode;
                if let Some(lvl) = level
                    && (!dragging_noise || mode_changed)
                {
                    state.set_noise_level_for_mode(mode, lvl);
                    if mode == NoiseMode::Anc && state.uses_legacy_adaptive_anc() {
                        state.auto_noise = lvl == 3;
                    }
                }
            }
        }
        config_id::SMART_DENOISE
        | config_id::AUTO_NOISE
        | config_id::ADAPTIVE_SENSE
        | config_id::PERSONALIZED_ANC
        | config_id::NOTIFICATION_SOUND
        | config_id::ADAPTIVE_VOLUME
        | config_id::ENHANCED_SOUND
        | config_id::AUTO_ANSWER_PHONE
        | config_id::LOW_LATENCY
        | config_id::DUAL_CONNECTION
            if !val.is_empty() =>
        {
            if let Some(slot) = state.bool_config_mut(id) {
                *slot = val[0] != 0;
            }
        }
        config_id::NOTIFICATION_VOLUME => {
            if let Some(parsed) = parse_notification_volume(val, state.notification_volume) {
                if dragging_notif_vol {
                    // Keep the user's dragged current level while still accepting min/max/recommended bounds.
                    let prev_current = state
                        .notification_volume
                        .map_or(parsed.current, |v| v.current);
                    state.notification_volume = Some(NotificationVolume {
                        current: prev_current.clamp(parsed.min, parsed.max),
                        ..parsed
                    });
                } else {
                    state.notification_volume = Some(parsed);
                }
            }
        }
        config_id::VOICE_DETECTION => {
            if let Some(mode) = parse_voice_detection(val) {
                state.voice_detection = mode;
            }
        }
        config_id::FIT_CAPABILITY if !val.is_empty() => {
            state.ear_canal_detection_exist = val[0] != 0;
        }
        config_id::WEAR_STATUS => {
            if let Some(wear) = parse_wear_status(val) {
                state.wear_status = Some(wear);
            }
        }
        config_id::BLUETOOTH_INFO => {
            state.bluetooth_96k_blocked = parse_bluetooth_info_96k_blocked(val);
        }
        config_id::DOLBY_AUDIO_SPATIAL_MODE => {
            if let Some(mode) = parse_spatial_audio_mode(val) {
                state.spatial_audio_mode = mode;
            }
        }
        config_id::COMMUTING_IMMERSE if !val.is_empty() => {
            if let Some((mode, cause)) = parse_commute_mode_with_cause(val) {
                let prev_mode = state.commute_mode;
                state.commute_mode = mode;
                if state.initial_probe_done
                    && prev_mode != CommuteMode::Off
                    && mode == CommuteMode::Off
                    && cause == Some(0)
                {
                    notice = Some("Noise cancellation mode changed. Immersive commute is off.");
                }
            }
        }
        config_id::EQ_PRESET if !val.is_empty() => {
            if let Some(preset) = EqPreset::from_u8(val[0]) {
                state.eq_preset = preset;
            }
        }
        config_id::CUSTOM_EQ => {
            if !dragging_eq && let Some(parsed) = parse_custom_eq(val) {
                state.custom_eq = Some(parsed);
            }
        }
        config_id::SPATIAL_AUDIO_CONFIG | config_id::SPATIAL_AUDIO if !val.is_empty() => {
            state.spatial = SpatialConfig::from_raw(val[0]);
            if !state.spatial.spatial_enabled() {
                state.scene = None;
            }
        }
        config_id::VIRTUAL_SURROUND if !val.is_empty() => {
            state.virtual_surround = val[0] != 0;
        }
        config_id::SCENE_RENDERING => {
            if let Some(scene) = parse_scene_value(val) {
                state.scene = scene;
            }
        }
        config_id::FIND_DEVICE => {
            if let Some(ringing) = parse_find_device(val) {
                if ringing.is_some() {
                    state.find_expanded = true;
                }
                state.find_ringing = ringing;
            }
        }
        config_id::DUAL_SYNC_STATUS => {
            if let Some(wear) = parse_dual_sync_wear(val) {
                state.wear_detection = wear;
            }
        }
        config_id::GESTURE_REMAP => {
            for entry in parse_gestures(val) {
                if let Some(existing) = state
                    .gestures
                    .iter_mut()
                    .find(|e| e.gesture == entry.gesture)
                {
                    existing.merge_from(entry);
                } else {
                    state.gestures.push(entry);
                }
            }
        }
        config_id::GESTURE_NOISE_CYCLE => {
            if let Some((left, right)) = parse_gesture_noise_cycle(val) {
                if let Some(l) = left {
                    state.noise_cycle_left = Some(l);
                }
                if let Some(r) = right {
                    state.noise_cycle_right = Some(r);
                }
            }
        }
        config_id::FIRMWARE_VERSIONS => {
            if let Some((left, right)) = parse_firmware_versions(val) {
                state.firmware_left = Some(left);
                state.firmware_right = Some(right);
            }
        }
        config_id::DEVICE_NAME => {
            if !state.rename_in_flight
                && let Some(name) = parse_device_name(val)
            {
                state.device_name.clone_from(&name);
                if let Some(sel_id) = state.selected_device_id.as_deref() {
                    for dev in &mut state.paired_devices {
                        if dev.id == sel_id {
                            dev.name.clone_from(&name);
                        }
                    }
                }
            }
        }
        config_id::SERIAL_NUMBER => {
            if let Some(sn) = parse_serial_number(val) {
                state.serial_number = Some(sn);
            }
        }
        _ => {}
    }
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use buds_protocol::models::SoundScene;

    #[test]
    fn noise_mode_wear_warning_matrix() {
        let none = WearStatus {
            left_worn: false,
            right_worn: false,
            left_in_case: false,
            right_in_case: false,
        };
        let one = WearStatus {
            left_worn: true,
            right_worn: false,
            left_in_case: false,
            right_in_case: false,
        };
        let both = WearStatus {
            left_worn: true,
            right_worn: true,
            left_in_case: false,
            right_in_case: false,
        };

        assert!(
            noise_mode_wear_warning(NoiseMode::Anc, none, NoiseWearRequirement::BothEars).is_some()
        );
        assert!(
            noise_mode_wear_warning(NoiseMode::Anc, one, NoiseWearRequirement::BothEars).is_some()
        );
        assert_eq!(
            noise_mode_wear_warning(NoiseMode::Anc, both, NoiseWearRequirement::BothEars),
            None
        );
        assert_eq!(
            noise_mode_wear_warning(NoiseMode::Anc, one, NoiseWearRequirement::OneEar),
            None
        );
        assert_eq!(
            noise_mode_wear_warning(NoiseMode::Transparency, one, NoiseWearRequirement::BothEars),
            None
        );
        assert_eq!(
            noise_mode_wear_warning(NoiseMode::Off, none, NoiseWearRequirement::BothEars),
            None
        );
        assert_eq!(
            noise_mode_wear_warning(NoiseMode::Anc, none, NoiseWearRequirement::None),
            None
        );
    }

    #[test]
    fn apply_config_update_handles_bools_spatial_commute_and_rename_guard() {
        let mut st = AppState {
            initial_probe_done: true,
            ..Default::default()
        };

        assert_eq!(
            apply_config_update(
                &mut st,
                config_id::LOW_LATENCY,
                &[0x01],
                false,
                false,
                false
            ),
            None
        );
        assert!(st.low_latency);

        // FIT_CAPABILITY (0x003E) updates ear_canal_detection_exist.
        assert!(!st.ear_canal_detection_exist);
        let _ = apply_config_update(
            &mut st,
            config_id::FIT_CAPABILITY,
            &[0x01],
            false,
            false,
            false,
        );
        assert!(st.ear_canal_detection_exist);

        // Commute turning off with cause == 0 emits an info notice.
        st.commute_mode = CommuteMode::Flight;
        let notice = apply_config_update(
            &mut st,
            config_id::COMMUTING_IMMERSE,
            &[0x00, 0x00],
            false,
            false,
            false,
        );
        assert!(notice.is_some());
        assert_eq!(st.commute_mode, CommuteMode::Off);

        // Disabling Spatial Audio clears active scene.
        st.scene = Some(SoundScene::Music);
        let _ = apply_config_update(
            &mut st,
            config_id::SPATIAL_AUDIO_CONFIG,
            &[0x00],
            false,
            false,
            false,
        );
        assert_eq!(st.scene, None);

        // DEVICE_NAME is ignored while rename_in_flight == true.
        st.device_name = "New Name".into();
        st.rename_in_flight = true;
        let _ = apply_config_update(
            &mut st,
            config_id::DEVICE_NAME,
            b"Old Name\0",
            false,
            false,
            false,
        );
        assert_eq!(st.device_name, "New Name");

        st.rename_in_flight = false;
        let _ = apply_config_update(
            &mut st,
            config_id::DEVICE_NAME,
            b"Confirmed Name\0",
            false,
            false,
            false,
        );
        assert_eq!(st.device_name, "Confirmed Name");
    }

    #[test]
    fn merge_partial_device_scan_preserves_missing_transport_fields() {
        let prev = vec![PairedDevice {
            id: "ble-1".into(),
            name: "Redmi Buds 8 Pro".into(),
            ble_id: Some("ble-1".into()),
            ble_address: Some(0x1122_3344_5566),
            edr_address: Some(0xAABB_CCDD_EEFF),
            container_id: Some(0xDEAD_BEEF),
            ble_connected: true,
            edr_connected: true,
            is_connected: true,
        }];

        // Classic succeeds while BLE transiently fails.
        let merged = merge_partial_device_scan(
            &prev,
            PairedDeviceScan {
                devices: vec![PairedDevice {
                    id: "edr-1".into(),
                    name: "Redmi Buds 8 Pro".into(),
                    ble_id: None,
                    ble_address: None,
                    edr_address: Some(0xAABB_CCDD_EEFF),
                    container_id: Some(0xDEAD_BEEF),
                    ble_connected: false,
                    edr_connected: true,
                    is_connected: true,
                }],
                ble_ok: false,
                classic_ok: true,
            },
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, "ble-1");
        assert_eq!(merged[0].ble_id.as_deref(), Some("ble-1"));
        assert_eq!(merged[0].ble_address, Some(0x1122_3344_5566));
        assert_eq!(merged[0].edr_address, Some(0xAABB_CCDD_EEFF));
        assert!(merged[0].ble_connected);
        assert!(merged[0].edr_connected);
    }

    #[test]
    fn confirmed_config_merges_partial_tlvs_and_unifies_spatial_keys() {
        let mut st = AppState::default();

        // 1. Partial GESTURE_REMAP: initial left+right, then partial left-only update.
        let full_gestures = [0x01, 0x02, 0x03]; // DoubleTap: L=2, R=3
        record_confirmed_config(&mut st, config_id::GESTURE_REMAP, &full_gestures);
        let _ = apply_config_update(
            &mut st,
            config_id::GESTURE_REMAP,
            &full_gestures,
            false,
            false,
            false,
        );
        let partial_left = [0x01, 0x04, 0xFF]; // DoubleTap: L=4, R=unchanged
        record_confirmed_config(&mut st, config_id::GESTURE_REMAP, &partial_left);
        // Simulate optimistic failure on Right ear, then revert:
        st.gestures[0].set_action(GestureSide::Right, GestureActionValue::from_u8(9));
        assert!(revert_confirmed_config(&mut st, config_id::GESTURE_REMAP));
        assert_eq!(
            st.gestures[0]
                .action_for(GestureSide::Left)
                .map(GestureActionValue::as_u8),
            Some(4)
        );
        assert_eq!(
            st.gestures[0]
                .action_for(GestureSide::Right)
                .map(GestureActionValue::as_u8),
            Some(3)
        );

        // 2. Partial NOISE_LEVEL: 2-byte [Anc, 2], then 1-byte [Anc] must preserve level 2.
        record_confirmed_config(&mut st, config_id::NOISE_LEVEL, &[0x01, 0x02]);
        record_confirmed_config(&mut st, config_id::NOISE_LEVEL, &[0x01]);
        st.anc_level = 0;
        assert!(revert_confirmed_config(&mut st, config_id::NOISE_LEVEL));
        assert_eq!(st.noise_mode, NoiseMode::Anc);
        assert_eq!(st.anc_level, 2);

        // 3. Spatial 0x001D / 0x001E share the same confirmed slot.
        record_confirmed_config(&mut st, config_id::SPATIAL_AUDIO, &[0x09]);
        st.spatial = SpatialConfig::from_raw(0x00);
        assert!(revert_confirmed_config(
            &mut st,
            config_id::SPATIAL_AUDIO_CONFIG
        ));
        assert_eq!(st.spatial.raw, 0x09);
    }
}
