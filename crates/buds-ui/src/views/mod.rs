//! Native Windows 11 `WinUI` 3 views built with `windows-reactor` (`0.101.0`).

mod about;
mod hero;

use std::time::Duration;

use crate::bridge::{BluetoothBridge, WorkerCommand};
use crate::state::{
    ActiveTab, AppMessage, AppState, BannerSeverity, ConnectionStatus, SavedWindowPlacement,
    save_last_device_id, save_ui_prefs,
};
use buds_protocol::commands::{config_id, parse_firmware_versions, parse_serial_number};
use buds_protocol::models::BatterySnapshot;
use buds_transport::PairedDevice;
use windows_reactor::{
    Border, Brush, Component, ComponentContext, ComponentTimer, CornerRadius, FocusEventInfo,
    FontWeight, Grid, GridLength, HorizontalAlignment, InfoBar, InfoBarSeverity, Key, KeyedView,
    ScrollView, ScrollingContentOrientation, ScrollingScrollBarVisibility, StackPanel,
    SystemBackdrop, TextBlock, ThemeBrush, ThemeTransition, Thickness, TitleBar, VerticalAlignment,
    View, ViewContext, WindowConstraints, WindowPlacement, WindowVisuals, keyed,
};

const INFO_BANNER_AUTO_DISMISS: Duration = Duration::from_secs(4);

pub(crate) const SIDEBAR_WIDTH: f64 = 272.0;

/// Distinct Segoe Fluent Icons glyphs used across the dashboard.
pub(crate) mod glyphs {
    pub const LIST: &str = "\u{E8FD}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const EARBUDS: &str = "\u{E7F6}";
    pub const INFO: &str = "\u{E946}";
    pub const CHARGING: &str = "\u{E945}";
}

/// Content returned by a detail tab: either a scrollable list of cards or a vertically
/// and horizontally centered empty/disconnected state.
pub(crate) enum TabBody {
    Scrollable(Vec<KeyedView>),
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

/// Root `WinUI` 3 dashboard component.
#[derive(Default)]
pub struct BudsDashboard {
    state: AppState,
    bridge: Option<BluetoothBridge>,
    banner_timer: Option<ComponentTimer>,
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
                edr_address,
                ble_address,
            } if generation == current_gen => {
                if let Some(edr) = edr_address {
                    self.state.edr_address = Some(edr);
                }
                if let Some(ble) = ble_address {
                    self.state.ble_address = Some(ble);
                }
            }
            AppMessage::ConnectUnreachable { generation } if generation == current_gen => {
                self.state.status = ConnectionStatus::Disconnected;
                self.clear_banner();
            }
            AppMessage::SessionDisconnected { generation, reason } if generation == current_gen => {
                tracing::debug!(%reason, "session disconnected");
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
                apply_config_update(&mut self.state, id, &value);
            }
            AppMessage::InitialProbeCompleted { generation } if generation == current_gen => {
                self.state.initial_probe_done = true;
            }
            AppMessage::ErrorOccurred {
                generation,
                message,
            } if generation == current_gen => {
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
        }
    }

    fn update(&mut self, msg: Self::Message, ctx: &ComponentContext<Self>) {
        match msg {
            AppMessage::ClearInitialFocusSink => {
                self.state.initial_focus_sink_active = false;
            }
            AppMessage::DevicesLoaded(_)
            | AppMessage::RefreshDevicesFailed(_)
            | AppMessage::PassiveAdvertSeen { .. }
            | AppMessage::SessionConnected { .. }
            | AppMessage::RunInfoLoaded { .. }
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
        frame.into()
    }
}

fn apply_config_update(state: &mut AppState, id: u16, val: &[u8]) {
    match id {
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
}
