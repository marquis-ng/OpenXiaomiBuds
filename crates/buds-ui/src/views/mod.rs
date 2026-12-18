//! Native Windows 11 `WinUI` 3 views built with `windows-reactor` (`0.101.0`).

mod about;
mod audio;
mod gestures;
mod hero;
mod noise;

use std::time::{Duration, Instant};

use crate::bridge::{BluetoothBridge, SpatialSceneSync, WorkerCommand};
use crate::state::{
    ActiveTab, AppMessage, AppState, BannerSeverity, ConfirmDialog, ConnectionStatus,
    SavedWindowPlacement, save_last_device_id, save_ui_prefs,
};
use buds_protocol::commands::{
    DEFAULT_CUSTOM_EQ_FREQS_HZ, DEFAULT_CUSTOM_EQ_GAIN_BOUND, config_id,
    encode_set_gesture_noise_cycle_value, encode_set_gesture_value,
    parse_bluetooth_info_96k_blocked, parse_commute_mode_with_cause, parse_custom_eq,
    parse_firmware_versions, parse_gesture_noise_cycle, parse_gestures, parse_noise_level,
    parse_notification_volume, parse_scene_value, parse_serial_number, parse_spatial_audio_mode,
    parse_wear_status,
};
use buds_protocol::models::{
    BatterySnapshot, CommuteMode, CustomEqState, EqBand, EqPreset, GestureActionValue, GestureSide,
    NoiseMode, NotificationVolume, SoundScene, SpatialAudioMode, SpatialConfig, WearStatus,
};
use buds_transport::PairedDevice;
use windows_reactor::{
    Border, Brush, Button, ButtonStyle, Component, ComponentContext, ComponentTimer, ContentDialog,
    ContentDialogButton, ContentDialogExt, ContentDialogResult, CornerRadius, FocusEventInfo,
    FontIcon, FontWeight, Grid, GridLength, HorizontalAlignment, InfoBar, InfoBarSeverity, Key,
    KeyedView, ProgressRing, ScrollView, ScrollingContentOrientation, ScrollingScrollBarVisibility,
    StackPanel, SystemBackdrop, TextAlignment, TextBlock, TextWrapping, ThemeBrush,
    ThemeTransition, Thickness, TitleBar, ToggleSwitch, VerticalAlignment, View, ViewContext,
    WindowConstraints, WindowPlacement, WindowVisuals, keyed,
};

const SLIDER_DRAG_SUPPRESS_WINDOW: Duration = Duration::from_millis(850);
const INFO_BANNER_AUTO_DISMISS: Duration = Duration::from_secs(4);

pub(crate) const SIDEBAR_WIDTH: f64 = 272.0;
pub(crate) const ICON_COL_WIDTH: f64 = 24.0;
pub(crate) const COMBOBOX_MIN_WIDTH: f64 = 156.0;

/// Distinct Segoe Fluent Icons glyphs used across the dashboard.
pub(crate) mod glyphs {
    pub const LIST: &str = "\u{E8FD}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const EARBUDS: &str = "\u{E7F6}";
    pub const SOUND: &str = "\u{E8D6}";
    pub const GESTURES: &str = "\u{E815}";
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
}

/// Content returned by a detail tab: either a scrollable list of cards or a vertically
/// and horizontally centered empty/disconnected state.
pub(crate) enum TabBody {
    Scrollable(Vec<KeyedView>),
    Centered(View),
}

/// Desktop page title (`28px` `SemiBold`, matching `WinUI` 3 `TitleTextBlockStyle`).
pub(crate) fn page_title(title: &str) -> View {
    TextBlock::new()
        .text(title)
        .font_size(28.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
        .into()
}

/// Windows 11 `3px` vertical accent selection pill used in the Devices flyout.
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

/// Shared disconnected / connecting empty state matching Xiaomi Earbuds verbatim strings.
pub(crate) fn disconnected_empty_state(state: &AppState, glyph: &str) -> View {
    if state.is_connecting() {
        loading_state("Connecting…")
    } else {
        empty_state(
            glyph,
            "Earphones are disconnected",
            "Open the charging case or click Reconnect in the sidebar.",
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

fn default_custom_eq() -> CustomEqState {
    CustomEqState {
        mode: 0x0A,
        gain_bound: DEFAULT_CUSTOM_EQ_GAIN_BOUND,
        eq_id: 1,
        name: String::new(),
        bands: default_custom_eq_bands(),
    }
}

fn noise_mode_wear_warning(mode: NoiseMode, w: WearStatus) -> Option<&'static str> {
    match mode {
        NoiseMode::Anc => {
            if !w.any_worn() {
                Some("Put in your earphones")
            } else if !w.both_worn() {
                Some("Put in both earphones to be able to use this feature")
            } else {
                None
            }
        }
        NoiseMode::Transparency => (!w.any_worn()).then_some("Put in your earphones"),
        NoiseMode::Off => None,
    }
}

fn bool_config_requires_both_worn(id: u16) -> bool {
    id == config_id::PERSONALIZED_ANC
}

/// Root `WinUI` 3 dashboard component.
#[derive(Default)]
pub struct BudsDashboard {
    state: AppState,
    bridge: Option<BluetoothBridge>,
    banner_timer: Option<ComponentTimer>,
    last_noise_drag: Option<Instant>,
    last_eq_drag: Option<Instant>,
    last_notif_vol_drag: Option<Instant>,
}

impl BudsDashboard {
    fn send_worker(&self, cmd: WorkerCommand) {
        if let Some(b) = &self.bridge {
            b.send(cmd);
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

    fn clear_banner(&mut self) {
        self.banner_timer = None;
        self.state.clear_banner();
    }

    fn connect_device(&mut self, dev: PairedDevice) {
        let same_device = self.state.selected_device_id.as_deref() == Some(dev.id.as_str());
        self.state.session_generation = self.state.session_generation.wrapping_add(1);
        let generation = self.state.session_generation;
        self.state.reset_device_state(same_device);
        self.state.battery = BatterySnapshot::default();
        self.state.battery_from_advert_only = false;
        // Match official Xiaomi Earbuds: start from the OS Bluetooth paired device name,
        // then let GET/SET 0x0008 (DEVICE_NAME) update it once connected.
        if !dev.name.trim().is_empty() {
            self.state.device_name.clone_from(&dev.name);
        }
        self.state.selected_device_id = Some(dev.id.clone());
        self.state.persisted_device_id = Some(dev.id.clone());
        save_last_device_id(&dev.id);
        self.state.status = ConnectionStatus::Connecting;
        self.clear_banner();
        self.last_noise_drag = None;
        self.last_eq_drag = None;
        self.last_notif_vol_drag = None;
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
            AppMessage::DismissBanner => self.clear_banner(),
            AppMessage::AutoDismissBanner(banner_gen) => {
                if self.state.banner_generation == banner_gen {
                    self.clear_banner();
                }
            }
            AppMessage::RefreshDevices => {
                self.clear_banner();
                if self.state.show_retry_controls() {
                    self.state.auto_connect_attempted = false;
                }
                self.send_worker(WorkerCommand::RefreshDevices);
            }
            AppMessage::SelectDevice(id) => self.select_and_connect(&id),
            AppMessage::ConnectClicked => self.connect_selected_device(ctx),
            AppMessage::SetNoiseMode(mode) => {
                if !self.state.is_connected() || mode == self.state.noise_mode {
                    return;
                }
                if let Some(warning) = self
                    .state
                    .wear_status
                    .and_then(|w| noise_mode_wear_warning(mode, w))
                {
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
                if !self.state.is_connected()
                    || mode == NoiseMode::Off
                    || (mode == NoiseMode::Anc
                        && (self.state.smart_denoise || self.state.auto_noise))
                    || level == self.state.active_noise_level()
                {
                    return;
                }
                if let Some(warning) = self
                    .state
                    .wear_status
                    .and_then(|w| noise_mode_wear_warning(mode, w))
                {
                    self.show_banner(ctx, BannerSeverity::Warning, warning);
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
                if !self.state.can_write_config(id) {
                    return;
                }
                if enabled
                    && bool_config_requires_both_worn(id)
                    && self.state.wear_status.is_some_and(|w| !w.both_worn())
                {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.show_banner(
                        ctx,
                        BannerSeverity::Warning,
                        "Put in both earphones to be able to use this feature",
                    );
                    return;
                }
                let Some(slot) = self.state.bool_config_mut(id) else {
                    return;
                };
                if *slot == enabled {
                    return;
                }
                *slot = enabled;
                if enabled && id == config_id::SMART_DENOISE && self.state.auto_noise {
                    self.state.auto_noise = false;
                    if self.state.can_write_config(config_id::AUTO_NOISE) {
                        self.send_worker(WorkerCommand::WriteConfig {
                            config_id: config_id::AUTO_NOISE,
                            value: vec![0],
                        });
                    }
                } else if enabled && id == config_id::AUTO_NOISE && self.state.smart_denoise {
                    self.state.smart_denoise = false;
                    if self.state.can_write_config(config_id::SMART_DENOISE) {
                        self.send_worker(WorkerCommand::WriteConfig {
                            config_id: config_id::SMART_DENOISE,
                            value: vec![0],
                        });
                    }
                }
                self.clear_banner();
                self.send_worker(WorkerCommand::WriteConfig {
                    config_id: id,
                    value: vec![u8::from(enabled)],
                });
            }
            AppMessage::SetCommuteMode(mode) => {
                if !self.state.is_connected() || mode == self.state.commute_mode {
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
                if !self.state.is_connected() {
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
            AppMessage::DialogClosed(confirmed) => {
                let Some(dialog) = self.state.pending_dialog.take() else {
                    return;
                };
                if !confirmed || !self.state.is_connected() {
                    return;
                }
                match dialog {
                    ConfirmDialog::ResetCustomEq => {
                        self.handle_audio_action(&AppMessage::ResetCustomEq, ctx);
                    }
                }
            }
            _ => {}
        }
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
                if self.state.spatial.spatial_enabled() || same_preset {
                    return;
                }
                self.last_eq_drag = None;
                self.state.eq_preset = preset;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetEqPreset(preset));
            }
            AppMessage::SetCustomEqBand { index, gain_db } => {
                if self.state.spatial.spatial_enabled()
                    || self.state.eq_preset != EqPreset::Personalized
                {
                    return;
                }
                let (index, gain_db) = (*index, *gain_db);
                let eq = self.state.custom_eq.get_or_insert_with(default_custom_eq);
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
                if self.state.spatial.spatial_enabled()
                    || self.state.eq_preset != EqPreset::Personalized
                {
                    return;
                }
                self.state.pending_dialog = Some(ConfirmDialog::ResetCustomEq);
            }
            AppMessage::ResetCustomEq => {
                if self.state.spatial.spatial_enabled()
                    || self.state.eq_preset != EqPreset::Personalized
                {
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
                if enabled && self.state.bluetooth_96k_blocked {
                    self.state.toggle_revert_gen = self.state.toggle_revert_gen.wrapping_add(1);
                    self.show_banner(
                        ctx,
                        BannerSeverity::Warning,
                        "Dimensional audio isn't supported by this encoding format",
                    );
                    return;
                }
                let mut next = self.state.spatial.with_spatial_enabled(enabled);
                if enabled && next.virtual_surround_enabled() {
                    next = next.with_virtual_surround(false);
                    if self.state.can_write_config(config_id::VIRTUAL_SURROUND) {
                        self.send_worker(WorkerCommand::SetVirtualSurround(false));
                    }
                }
                self.state.spatial = next;
                let scene = if enabled {
                    if self.state.spatial_audio_mode == SpatialAudioMode::Xiaomi
                        && self.state.can_write_config(config_id::SCENE_RENDERING)
                        && self.state.scene.is_none()
                    {
                        self.state.scene = Some(SoundScene::Standard);
                        SpatialSceneSync::Activate(SoundScene::Standard)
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
                });
            }
            AppMessage::SetSpatialAudioMode(mode) => {
                let mode = *mode;
                if !self
                    .state
                    .can_write_config(config_id::DOLBY_AUDIO_SPATIAL_MODE)
                    || !self.state.spatial.spatial_enabled()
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
                if !self.state.spatial.spatial_enabled()
                    || self.state.spatial_audio_mode != SpatialAudioMode::Xiaomi
                    || self.state.bluetooth_96k_blocked
                    || enabled == self.state.spatial.head_tracking_enabled()
                {
                    return;
                }
                let next = self.state.spatial.with_head_tracking(enabled);
                self.state.spatial = next;
                self.clear_banner();
                self.send_worker(WorkerCommand::SetSpatial {
                    config: next,
                    scene: SpatialSceneSync::Unchanged,
                });
            }
            AppMessage::SetVirtualSurround(enabled) => {
                let enabled = *enabled;
                if !self.state.can_write_config(config_id::VIRTUAL_SURROUND)
                    || enabled == self.state.spatial.virtual_surround_enabled()
                {
                    return;
                }
                if enabled && self.state.spatial.spatial_enabled() {
                    let off = self
                        .state
                        .spatial
                        .with_spatial_enabled(false)
                        .with_virtual_surround(true);
                    self.state.spatial = off;
                    self.state.scene = None;
                    if self.state.can_write_config(config_id::SPATIAL_AUDIO) {
                        self.send_worker(WorkerCommand::SetSpatial {
                            config: off,
                            scene: SpatialSceneSync::Clear,
                        });
                    }
                } else {
                    self.state.spatial = self.state.spatial.with_virtual_surround(enabled);
                }
                self.clear_banner();
                self.send_worker(WorkerCommand::SetVirtualSurround(enabled));
            }
            AppMessage::SetScene(scene) => {
                let scene = *scene;
                if !self.state.spatial.spatial_enabled()
                    || self.state.spatial_audio_mode != SpatialAudioMode::Xiaomi
                    || self.state.bluetooth_96k_blocked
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

    fn on_devices_loaded(&mut self, list: Vec<PairedDevice>) {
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
            self.state.battery_from_advert_only = false;
            self.state.selected_device_id = next_id;
            if let Some(name) = next_name {
                self.state.device_name = name;
            } else {
                self.state.device_name = "Xiaomi Earbuds".to_string();
            }
        }

        if !self.state.auto_connect_attempted
            && self.state.show_retry_controls()
            && let Some(target) = self
                .state
                .selected_device_id
                .as_deref()
                .and_then(|id| self.state.paired_devices.iter().find(|d| d.id == id))
                .cloned()
        {
            self.state.auto_connect_attempted = true;
            self.connect_device(target);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_worker_event(&mut self, msg: AppMessage, ctx: &ComponentContext<Self>) {
        let current_gen = self.state.session_generation;
        match msg {
            AppMessage::DevicesLoaded(list) => self.on_devices_loaded(list),
            AppMessage::RefreshDevicesFailed(err) => {
                self.show_banner(
                    ctx,
                    BannerSeverity::Error,
                    format!("Couldn't refresh Bluetooth devices ({err})"),
                );
            }
            AppMessage::PassiveAdvertSeen {
                ble_address,
                battery,
            } => {
                if !self.state.is_connected()
                    && self.state.matches_selected_address(ble_address)
                    && (battery.left.percent.is_some()
                        || battery.right.percent.is_some()
                        || battery.case.percent.is_some())
                {
                    self.state.battery = battery;
                    self.state.battery_from_advert_only = true;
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
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                self.state.reset_device_state(true);
                self.state.status = ConnectionStatus::Connected(transport);
                if let Some(sel_id) = self.state.selected_device_id.as_deref() {
                    for dev in &mut self.state.paired_devices {
                        if dev.id == sel_id {
                            dev.is_connected = true;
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
                if let Some(bat) = battery {
                    self.state.battery = bat;
                    self.state.battery_from_advert_only = false;
                }
            }
            AppMessage::RunInfoLoaded {
                generation,
                anc_mode,
                edr_address,
                ble_address,
            } if generation == current_gen => {
                if let Some(mode) = anc_mode {
                    self.state.noise_mode = mode;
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
            }
            AppMessage::ConnectUnreachable { generation } if generation == current_gen => {
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                self.state.status = ConnectionStatus::Disconnected;
                self.state.pending_dialog = None;
                self.clear_banner();
            }
            AppMessage::SessionDisconnected { generation, reason } if generation == current_gen => {
                tracing::debug!(%reason, "session disconnected");
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                self.state.status = ConnectionStatus::Disconnected;
                if let Some(sel_id) = self.state.selected_device_id.as_deref() {
                    for dev in &mut self.state.paired_devices {
                        if dev.id == sel_id {
                            dev.is_connected = false;
                        }
                    }
                }
                self.clear_banner();
                self.state.reset_device_state(true);
                self.state.battery = BatterySnapshot::default();
                self.state.battery_from_advert_only = false;
            }
            AppMessage::BatteryUpdated {
                generation,
                battery,
            } if generation == current_gen => {
                self.state.battery = battery;
                self.state.battery_from_advert_only = false;
            }
            AppMessage::ConfigUpdated {
                generation,
                config_id: id,
                value,
            } if generation == current_gen => {
                self.state.verified_configs.insert(id);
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
            }
            AppMessage::InitialProbeCompleted { generation } if generation == current_gen => {
                self.state.initial_probe_done = true;
            }
            AppMessage::ErrorOccurred {
                generation,
                message,
            } if generation == current_gen => {
                // Allow error-revert slider readbacks to take effect immediately.
                self.last_noise_drag = None;
                self.last_eq_drag = None;
                self.last_notif_vol_drag = None;
                if matches!(self.state.status, ConnectionStatus::Connecting) {
                    self.state.status = ConnectionStatus::Error(message.clone());
                }
                self.show_banner(ctx, BannerSeverity::Error, message);
            }
            _ => {}
        }
    }
}

impl Component for BudsDashboard {
    type Input = ();
    type Message = AppMessage;

    fn create(_input: &Self::Input, ctx: &ComponentContext<Self>) -> Self {
        let completion = ctx.completion();
        let bridge = BluetoothBridge::spawn(move |msg| {
            let _ = completion.clone().complete(msg);
        });
        bridge.send(WorkerCommand::RefreshDevices);

        let mut state = AppState::default();
        if let Some(persisted_id) = state.persisted_device_id.clone() {
            state.selected_device_id = Some(persisted_id);
        }

        Self {
            state,
            bridge: Some(bridge),
            banner_timer: None,
            last_noise_drag: None,
            last_eq_drag: None,
            last_notif_vol_drag: None,
        }
    }

    fn update(&mut self, msg: Self::Message, ctx: &ComponentContext<Self>) {
        match msg {
            AppMessage::NoOp => {}
            AppMessage::ClearInitialFocusSink => {
                self.state.initial_focus_sink_active = false;
            }
            AppMessage::DevicesLoaded(_)
            | AppMessage::RefreshDevicesFailed(_)
            | AppMessage::PassiveAdvertSeen { .. }
            | AppMessage::SessionConnected { .. }
            | AppMessage::RunInfoLoaded { .. }
            | AppMessage::NoiseModeUpdated { .. }
            | AppMessage::ConnectUnreachable { .. }
            | AppMessage::SessionDisconnected { .. }
            | AppMessage::BatteryUpdated { .. }
            | AppMessage::ConfigUpdated { .. }
            | AppMessage::InitialProbeCompleted { .. }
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
            ActiveTab::About => ("tab-about", "About earphones", about::render(state)),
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
                    .children_transitions([ThemeTransition::Entrance])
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

        let detail_body_host = Grid::new()
            .grid_row(1)
            .children_transitions([ThemeTransition::Content])
            .keyed_children([keyed(tab_key, detail_body)]);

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

        let title_bar = TitleBar::new().title("OpenXiaomiBuds");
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
            .close_button_text("Cancel")
            .on_closed(ctx.callback(|res: ContentDialogResult| {
                AppMessage::DialogClosed(res == ContentDialogResult::Primary)
            }));
        match state.pending_dialog {
            Some(ConfirmDialog::ResetCustomEq) => {
                dialog = dialog
                    .title("Clear parameters now?")
                    .primary_button_text("Continue")
                    .is_primary_button_enabled(true)
                    .default_button(ContentDialogButton::Close);
            }
            None => {
                dialog = dialog
                    .title("")
                    .is_primary_button_enabled(false)
                    .default_button(ContentDialogButton::Close);
            }
        }

        frame.content_dialog(dialog)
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
                let prev = state.commute_mode;
                state.commute_mode = mode;
                if mode == CommuteMode::Off && prev != CommuteMode::Off && cause == Some(0) {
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
            let prev_vs = state.spatial.virtual_surround_enabled();
            let mut next = SpatialConfig::from_raw(val[0]);
            if state
                .verified_configs
                .contains(&config_id::VIRTUAL_SURROUND)
            {
                next = next.with_virtual_surround(prev_vs);
            }
            state.spatial = next;
            if !state.spatial.spatial_enabled() {
                state.scene = None;
            }
        }
        config_id::VIRTUAL_SURROUND if !val.is_empty() => {
            state.spatial = state.spatial.with_virtual_surround(val[0] != 0);
        }
        config_id::SCENE_RENDERING => {
            if let Some(scene) = parse_scene_value(val) {
                state.scene = scene;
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
        config_id::SERIAL_NUMBER => {
            if let Some(sn) = parse_serial_number(val) {
                state.serial_number = Some(sn);
            }
        }
        _ => {}
    }
    notice
}
