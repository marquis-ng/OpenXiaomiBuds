//! App-level Settings page (always accessible, even when earphones are disconnected).

use windows_reactor::{
    Border, Brush, Button, ButtonStyle, CornerRadius, FontIcon, FontWeight, HorizontalAlignment,
    KeyedView, Orientation, StackPanel, TextBlock, ThemeBrush, Thickness, VerticalAlignment, View,
    ViewContext, keyed,
};

use super::{
    BudsDashboard, TabBody, glyphs, section_header, settings_card, settings_icon_row,
    settings_toggle_row,
};
use crate::state::{AppMessage, AppState};

/// Renders a Fluent keycap pill matching Microsoft `PowerToys`' `ShortcutControl`.
pub(crate) fn keycap_pill(label: &str) -> View {
    Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .background(Brush::Theme(ThemeBrush::CardBackground))
        .border_brush(Brush::Theme(ThemeBrush::CardStroke))
        .border_thickness(Thickness::uniform(1.0))
        .padding(Thickness::xy(8.0, 4.0))
        .min_width(28.0)
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(label)
                .font_size(12.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .into()
}

pub(crate) fn render(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> TabBody {
    let prefs = &state.prefs;
    let mut rows: Vec<KeyedView> = Vec::new();

    rows.push(keyed(
        "app-settings-general-hdr",
        section_header("General", true),
    ));

    rows.push(keyed(
        format!("app-settings-startup-{}", state.toggle_revert_gen),
        settings_toggle_row(
            glyphs::STARTUP,
            "Start with Windows",
            "Launch OpenXiaomiBuds when you sign in",
            prefs.start_with_windows,
            true,
            ctx.callback(AppMessage::SetStartWithWindows),
        ),
    ));

    rows.push(keyed(
        "app-settings-low-battery",
        settings_toggle_row(
            glyphs::NOTIFICATIONS,
            "Low-battery notifications",
            "Notify when an earphone or the charging case drops to 20% or below",
            prefs.low_battery_notifications,
            true,
            ctx.callback(AppMessage::SetLowBatteryNotifications),
        ),
    ));

    rows.push(keyed(
        "app-settings-keep-connected",
        settings_toggle_row(
            glyphs::DUAL_CONNECTION,
            "Keep connected in background",
            "May prevent other companion apps from connecting while running in the background",
            prefs.keep_connected_in_background,
            true,
            ctx.callback(AppMessage::SetKeepConnectedInBackground),
        ),
    ));

    rows.push(keyed(
        "app-settings-shortcuts-hdr",
        section_header("Shortcuts", false),
    ));

    rows.push(keyed("app-settings-shortcut", shortcut_row(prefs, ctx)));

    rows.push(keyed(
        "app-settings-storage-hdr",
        section_header("Storage", false),
    ));

    let clear_btn = Button::new()
        .content("Clear cache")
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(2)
        .on_click(ctx.message(AppMessage::ClearCache));

    rows.push(keyed(
        "app-settings-clear-cache",
        settings_card(settings_icon_row(
            glyphs::DELETE,
            "Cached product data",
            "Remove the locally cached product catalog, device metadata, and downloaded earphone images",
            true,
            clear_btn,
        )),
    ));

    TabBody::Scrollable(rows)
}

fn shortcut_row(prefs: &crate::prefs::AppPrefs, ctx: &mut ViewContext<BudsDashboard>) -> View {
    let mut shortcut_right: Vec<View> = Vec::new();
    if let Some(binding) = prefs.active_noise_shortcut() {
        for key in binding.key_labels() {
            shortcut_right.push(keycap_pill(&key));
        }
    } else {
        shortcut_right.push(
            TextBlock::new()
                .text("None")
                .font_size(13.0)
                .opacity(0.6)
                .margin(Thickness::new(0.0, 0.0, 4.0, 0.0))
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
    }
    shortcut_right.push(
        Button::new()
            .style(ButtonStyle::Subtle)
            .width(32.0)
            .height(32.0)
            .padding(Thickness::uniform(0.0))
            .horizontal_content_alignment(HorizontalAlignment::Center)
            .vertical_content_alignment(VerticalAlignment::Center)
            .content(FontIcon::new().glyph(glyphs::EDIT).font_size(14.0))
            .on_click(ctx.message(AppMessage::OpenShortcutDialog))
            .into(),
    );

    let shortcut_controls = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(2)
        .children(shortcut_right);

    settings_card(settings_icon_row(
        glyphs::KEYBOARD,
        "Cycle noise control",
        "Switch between noise control modes from anywhere",
        true,
        shortcut_controls,
    ))
}
