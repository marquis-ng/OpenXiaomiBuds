//! Fixed `272px` Windows 11 desktop left sidebar (Windows 11 Settings / Surface App pattern):
//! - Transparent over `SystemBackdrop::Mica` (matching Windows 11 Settings navigation pane)
//! - Top-right `32x32` square list icon button opening a compact `WinUI` 3 `Flyout` with native
//!   accent selection indicators and a bottom Refresh devices action
//! - Fixed-height `112px` artwork slot with zero layout shift, coupled to the selected device name
//!   (shown both when connected and when disconnected)
//! - Auto-connect on launch; clickable link-styled status label when disconnected or failed (zero layout shift)
//! - Flat 3-column L / R / Case battery telemetry
//! - Vertical Fluent navigation rail with rounded selection pill + 3px accent bar

use buds_protocol::models::BatteryCell;
use windows_reactor::{
    Border, Brush, Button, ButtonStyle, Color, CornerRadius, Flyout, FlyoutExt, FlyoutPlacement,
    FontIcon, FontWeight, Grid, GridLength, HorizontalAlignment, Image, KeyedView, Orientation,
    ProgressRing, ScrollView, ScrollingContentOrientation, ScrollingScrollBarVisibility,
    StackPanel, Stretch, TextAlignment, TextBlock, TextTrimming, TextWrapping, ThemeBrush,
    Thickness, VerticalAlignment, View, ViewContext, keyed,
};

use super::{BudsDashboard, accent_pill_indicator, glyphs};
use crate::state::{ActiveTab, AppMessage, AppState, DeviceImageState};

#[allow(clippy::too_many_lines)]
pub(crate) fn render_sidebar(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> View {
    let mut top_items: Vec<KeyedView> = Vec::new();

    // Top-right utility button: single square 32x32 list icon opening a native `WinUI` 3 Flyout
    // with 3px accent selection indicators for paired earbuds and a Refresh devices action below.
    let devices_btn = Button::new()
        .style(ButtonStyle::Subtle)
        .width(32.0)
        .height(32.0)
        .padding(Thickness::uniform(0.0))
        .horizontal_alignment(HorizontalAlignment::Right)
        .horizontal_content_alignment(HorizontalAlignment::Center)
        .vertical_content_alignment(VerticalAlignment::Center)
        .content(FontIcon::new().glyph(glyphs::LIST).font_size(14.0))
        .flyout_with(
            Flyout::rich(render_devices_flyout(state, ctx))
                .placement(FlyoutPlacement::BottomEdgeAlignedRight),
        );
    top_items.push(keyed("sidebar-devices-btn", devices_btn));

    // Fixed-height 112px artwork slot so switching between Loading -> Loaded -> Unavailable
    // never causes vertical or horizontal layout shift.
    let artwork_inner: View = match &state.device_image {
        DeviceImageState::Loaded(img) => Image::new()
            .source_data(img.clone())
            .stretch(Stretch::Uniform)
            .height(112.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
        DeviceImageState::Loading => ProgressRing::new()
            .is_active(true)
            .width(24.0)
            .height(24.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
        DeviceImageState::Unavailable => FontIcon::new()
            .glyph(glyphs::EARBUDS)
            .font_size(32.0)
            .opacity(0.32)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    };
    let artwork = Border::new()
        .height(112.0)
        .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .content(artwork_inner);

    let title_block = StackPanel::new()
        .spacing(2.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .children((
            TextBlock::new()
                .text(&state.device_name)
                .font_size(18.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .text_alignment(TextAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center),
            {
                let status_content: View = if state.show_retry_controls() {
                    let on_click = if state.paired_devices.is_empty() {
                        ctx.message(AppMessage::RefreshDevices)
                    } else {
                        ctx.message(AppMessage::ConnectClicked)
                    };
                    Button::new()
                        .style(ButtonStyle::Subtle)
                        .height(24.0)
                        .padding(Thickness::xy(8.0, 0.0))
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center)
                        .horizontal_content_alignment(HorizontalAlignment::Center)
                        .vertical_content_alignment(VerticalAlignment::Center)
                        .content(
                            Border::new()
                                .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
                                .border_brush(Brush::Theme(ThemeBrush::AccentText))
                                .content(
                                    TextBlock::new()
                                        .text(state.transport_label())
                                        .font_size(12.0)
                                        .foreground(Brush::Theme(ThemeBrush::AccentText)),
                                ),
                        )
                        .on_click(on_click)
                        .into()
                } else {
                    TextBlock::new()
                        .text(state.transport_label())
                        .font_size(12.0)
                        .opacity(0.68)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center)
                        .into()
                };
                Border::new()
                    .height(24.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .content(status_content)
            },
        ));

    top_items.push(keyed("sidebar-artwork", artwork));
    top_items.push(keyed("sidebar-title", title_block));

    // Flat 3-column battery telemetry (always visible in sidebar)
    let battery_grid = Grid::new()
        .margin(Thickness::new(0.0, 8.0, 0.0, 4.0))
        .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
        .column_spacing(10.0)
        .children((
            battery_column("L", state.battery.left, 0, state.is_light_theme),
            battery_column("R", state.battery.right, 1, state.is_light_theme),
            battery_column("Case", state.battery.case, 2, state.is_light_theme),
        ));
    top_items.push(keyed("sidebar-battery", battery_grid));

    // Vertical Windows 11 Navigation Rail
    let nav_rail = StackPanel::new().spacing(4.0).children((
        nav_item(
            glyphs::EARBUDS,
            "Noise control",
            state.active_tab == ActiveTab::Noise,
            ctx.message(AppMessage::SelectTab(ActiveTab::Noise)),
        ),
        nav_item(
            glyphs::SOUND,
            "Sound",
            state.active_tab == ActiveTab::Sound,
            ctx.message(AppMessage::SelectTab(ActiveTab::Sound)),
        ),
        nav_item(
            glyphs::GESTURES,
            "Gestures",
            state.active_tab == ActiveTab::Gestures,
            ctx.message(AppMessage::SelectTab(ActiveTab::Gestures)),
        ),
        nav_item(
            glyphs::FEATURES,
            "More features",
            state.active_tab == ActiveTab::Settings,
            ctx.message(AppMessage::SelectTab(ActiveTab::Settings)),
        ),
        nav_item(
            glyphs::INFO,
            "About earphones",
            state.active_tab == ActiveTab::About,
            ctx.message(AppMessage::SelectTab(ActiveTab::About)),
        ),
    ));

    let footer_nav = StackPanel::new()
        .spacing(8.0)
        .grid_row(2)
        .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
        .children((
            Border::new()
                .height(1.0)
                .background(Brush::Theme(ThemeBrush::CardStroke)),
            nav_item(
                glyphs::SETTINGS,
                "Settings",
                state.active_tab == ActiveTab::AppSettings,
                ctx.message(AppMessage::SelectTab(ActiveTab::AppSettings)),
            ),
        ));

    let sidebar_content = Grid::new()
        .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
        .children((
            StackPanel::new()
                .spacing(8.0)
                .grid_row(0)
                .keyed_children(top_items),
            ScrollView::new()
                .grid_row(1)
                .margin(Thickness::new(0.0, 14.0, 0.0, 0.0))
                .content_orientation(ScrollingContentOrientation::Vertical)
                .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
                .content(nav_rail),
            footer_nav,
        ));

    // Leave background transparent and omit right-edge border so Windows 11 Mica Base flows
    // seamlessly between the navigation pane and the detail pane (matching Windows 11 Settings).
    Border::new()
        .grid_column(0)
        .padding(Thickness::uniform(16.0))
        .content(sidebar_content)
        .into()
}

fn render_devices_flyout(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> View {
    let selected_id = state.selected_device_id.as_deref();
    let mut items: Vec<KeyedView> = Vec::new();

    if state.paired_devices.is_empty() {
        items.push(keyed(
            "flyout-empty",
            TextBlock::new()
                .text("No paired earbuds")
                .font_size(13.0)
                .opacity(0.55)
                .margin(Thickness::xy(10.0, 6.0)),
        ));
    } else {
        for dev in &state.paired_devices {
            let is_selected = selected_id == Some(dev.id.as_str());
            let display_name = if is_selected && state.is_connected() {
                state.device_name.as_str()
            } else {
                dev.name.as_str()
            };
            items.push(keyed(
                format!("flyout-dev-{}", dev.id),
                device_flyout_item(
                    display_name,
                    is_selected,
                    if is_selected {
                        state.is_connected()
                    } else {
                        dev.is_connected
                    },
                    !state.is_connecting(),
                    ctx.message(AppMessage::SelectDevice(dev.id.clone())),
                ),
            ));
        }
    }

    items.push(keyed(
        "flyout-sep",
        Border::new()
            .height(1.0)
            .margin(Thickness::new(4.0, 3.0, 4.0, 3.0))
            .background(Brush::Theme(ThemeBrush::CardStroke)),
    ));

    let refresh_row = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            FontIcon::new()
                .glyph(glyphs::REFRESH)
                .font_size(12.0)
                .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text("Refresh devices")
                .font_size(13.0)
                .vertical_alignment(VerticalAlignment::Center),
        ));
    let refresh_btn = Button::new()
        .style(ButtonStyle::Subtle)
        .is_enabled(!state.is_connecting())
        .min_height(30.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Left)
        .padding(Thickness::new(10.0, 4.0, 10.0, 4.0))
        .content(refresh_row)
        .on_click(ctx.message(AppMessage::RefreshDevices));
    items.push(keyed("flyout-refresh", refresh_btn));

    // Counteract WinUI 3's default FlyoutContentThemePadding (16, 15, 16, 17) so the popup
    // matches a compact native MenuFlyout (~4px uniform outer margin).
    ScrollView::new()
        .max_height(320.0)
        .max_width(280.0)
        .content_orientation(ScrollingContentOrientation::Vertical)
        .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
        .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
        .margin(Thickness::new(-12.0, -11.0, -12.0, -13.0))
        .content(
            StackPanel::new()
                .min_width(184.0)
                .spacing(2.0)
                .keyed_children(items),
        )
        .into()
}

fn device_flyout_item(
    name: &str,
    selected: bool,
    connected: bool,
    enabled: bool,
    on_click: impl windows_reactor::IntoUnitCallback,
) -> View {
    let mut row_children: Vec<View> = vec![
        TextBlock::new()
            .text(name)
            .font_size(13.0)
            .font_weight(if selected {
                FontWeight::SEMI_BOLD
            } else {
                FontWeight::NORMAL
            })
            .text_trimming(TextTrimming::CharacterEllipsis)
            .max_lines(1)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(0)
            .into(),
    ];
    if connected {
        row_children.push(
            TextBlock::new()
                .text("Connected")
                .font_size(12.0)
                .opacity(0.55)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .into(),
        );
    }

    let content = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(12.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .children(row_children);

    let button = Button::new()
        .style(ButtonStyle::Subtle)
        .is_enabled(enabled)
        .min_height(30.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::new(10.0, 4.0, 10.0, 4.0))
        .content(content)
        .on_click(on_click);

    let mut wrapper = Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .content(Grid::new().children((button, accent_pill_indicator(selected, 12.0))));
    if selected {
        wrapper = wrapper.background(Brush::Theme(ThemeBrush::CardBackground));
    }
    wrapper.into()
}

/// Windows 11 Settings-style navigation item:
/// Always uses `ButtonStyle::Subtle` (avoiding `ButtonStyle::Default` which clears `WinUI` 3's
/// rounded `DefaultButtonStyle`), wrapped in a 4px rounded `Border` with a 3px left accent pill
/// when selected.
fn nav_item(
    glyph: &str,
    label: &str,
    selected: bool,
    on_click: impl windows_reactor::IntoUnitCallback,
) -> View {
    let row = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(12.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            FontIcon::new()
                .glyph(glyph)
                .font_size(16.0)
                .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(label)
                .font_size(14.0)
                .font_weight(if selected {
                    FontWeight::SEMI_BOLD
                } else {
                    FontWeight::NORMAL
                })
                .vertical_alignment(VerticalAlignment::Center),
        ));

    let button = Button::new()
        .style(ButtonStyle::Subtle)
        .min_height(38.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Left)
        .padding(Thickness::new(14.0, 6.0, 12.0, 6.0))
        .content(row)
        .on_click(on_click);

    let mut wrapper = Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .content(Grid::new().children((button, accent_pill_indicator(selected, 16.0))));
    if selected {
        wrapper = wrapper.background(Brush::Theme(ThemeBrush::CardBackground));
    }
    wrapper.into()
}

/// Low-battery warning threshold (percent), matching Xiaomi Earbuds `BatteryView`.
const LOW_BATTERY_PERCENT: u8 = 20;

/// Drop-in shim for `WinUI` 3 `SystemFillColorSuccessBrush` until `windows-reactor` exposes
/// `ThemeBrush::SystemSuccess` (at which point this collapses to `Brush::Theme(...)`).
fn system_success_brush(is_light_theme: bool) -> Brush {
    Brush::Solid(if is_light_theme {
        Color::rgb(0x0F, 0x7B, 0x0F)
    } else {
        Color::rgb(0x6C, 0xCB, 0x5F)
    })
}

/// Drop-in shim for `WinUI` 3 `ProgressBarBackground` (`ControlStrongStrokeColorDefaultBrush`)
/// until `windows-reactor` exposes a matching `ThemeBrush` variant.
fn control_strong_stroke_brush(is_light_theme: bool) -> Brush {
    Brush::Solid(if is_light_theme {
        Color::argb(0x72, 0x00, 0x00, 0x00)
    } else {
        Color::argb(0x8B, 0xFF, 0xFF, 0xFF)
    })
}

fn battery_column(label: &str, reading: BatteryCell, col: i32, is_light_theme: bool) -> View {
    let available = reading.percent.is_some();
    let pct = reading.percent.unwrap_or(0).min(100);
    let charging = available && reading.charging == Some(true);
    let low_battery = available && !charging && pct <= LOW_BATTERY_PERCENT;
    let pct_text = reading
        .percent
        .map_or_else(|| "—".to_string(), |p| format!("{p}%"));

    let mut value_items: Vec<View> = vec![
        TextBlock::new()
            .text(pct_text)
            .font_size(15.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .opacity(if available { 1.0 } else { 0.4 })
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    ];

    let success_brush = charging.then(|| system_success_brush(is_light_theme));
    if let Some(brush) = success_brush {
        value_items.push(
            FontIcon::new()
                .glyph(glyphs::CHARGING)
                .font_size(12.0)
                .foreground(brush)
                .margin(Thickness::new(0.0, 2.0, 0.0, 0.0))
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
    }

    let fill_brush = if let Some(brush) = success_brush {
        brush
    } else if low_battery {
        Brush::Theme(ThemeBrush::SystemCritical)
    } else {
        Brush::Theme(ThemeBrush::Accent)
    };
    let track_brush = control_strong_stroke_brush(is_light_theme);

    let bar_track = battery_bar(available, pct, fill_brush, track_brush);

    StackPanel::new()
        .spacing(4.0)
        .grid_column(col)
        .children((
            TextBlock::new()
                .text(label)
                .font_size(12.0)
                .opacity(0.6)
                .horizontal_alignment(HorizontalAlignment::Center),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(3.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children(value_items),
            bar_track,
        ))
        .into()
}

/// Custom `WinUI` 3 `ProgressBar`-matched battery bar (since `windows-reactor` `ProgressBar`
/// does not expose `.foreground()`): 1px centered `ControlStrongStrokeColorDefaultBrush` rail
/// with a 3px rounded fill (green when charging, red when <= 20%, accent otherwise).
fn battery_bar(available: bool, pct: u8, fill_brush: Brush, track_brush: Brush) -> View {
    if !available {
        // Reserve the 3px bar slot without drawing an empty track under "—" (zero layout shift).
        return Border::new().height(3.0).into();
    }

    let fill_radius = CornerRadius::uniform(1.5);
    let rail = Border::new()
        .height(1.0)
        .corner_radius(CornerRadius::uniform(0.5))
        .vertical_alignment(VerticalAlignment::Center)
        .background(track_brush);

    if pct == 0 {
        return Grid::new().height(3.0).children((rail,)).into();
    }

    if pct >= 100 {
        return Border::new()
            .height(3.0)
            .corner_radius(fill_radius)
            .background(fill_brush)
            .into();
    }

    let filled = f64::from(pct);
    let remaining = f64::from(100 - pct);
    let fill = Border::new()
        .height(3.0)
        .min_width(3.0)
        .corner_radius(fill_radius)
        .background(fill_brush)
        .grid_column(0);

    let fill_layer = Grid::new()
        .columns([GridLength::Star(filled), GridLength::Star(remaining)])
        .children((fill,));

    Grid::new().height(3.0).children((rail, fill_layer)).into()
}
