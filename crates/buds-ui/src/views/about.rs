//! Dedicated About earphones detail page.
//!
//! Displays up to 4 device information rows in order:
//! 1. Model (sales model number from Xiaomi cloud catalog, e.g. `M2549E1`)
//! 2. MAC address
//! 3. Firmware version
//! 4. Serial No. (shown when reported via `0x0065`)

use windows_reactor::{
    Grid, GridLength, HorizontalAlignment, KeyedView, TextBlock, VerticalAlignment, View, keyed,
};

use super::{GroupRow, TabBody, group_row, section_header, settings_card_group};
use crate::state::AppState;

pub(crate) fn render(state: &AppState) -> TabBody {
    let model_text = state
        .resolved_model_display()
        .unwrap_or_else(|| "—".to_string());
    let mac_text = state
        .resolved_mac_address()
        .unwrap_or_else(|| "—".to_string());
    let fw_text = match (state.firmware_left, state.firmware_right) {
        (Some(l), Some(r)) if l == r => format!("{l}"),
        (Some(l), Some(r)) => format!("L {l} / R {r}"),
        (Some(l), None) => format!("L {l}"),
        (None, Some(r)) => format!("R {r}"),
        (None, None) => "—".to_string(),
    };
    let mut detail_rows: Vec<GroupRow> = vec![
        group_row("about-model", info_row("Model", &model_text)),
        group_row("about-mac", info_row("MAC address", &mac_text)),
        group_row("about-fw", info_row("Firmware version", &fw_text)),
    ];
    let hide_serial =
        state.is_connected() && state.initial_probe_done && state.serial_number.is_none();
    if !hide_serial {
        let sn_text = state.serial_number.as_deref().unwrap_or("—");
        detail_rows.push(group_row("about-sn", info_row("Serial No.", sn_text)));
    }

    let rows: Vec<KeyedView> = vec![
        keyed(
            "about-device-hdr",
            section_header("Device information", true),
        ),
        keyed("about-device-card", settings_card_group(detail_rows)),
    ];

    TabBody::Scrollable(rows)
}

fn info_row(label: &str, value: &str) -> View {
    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(12.0)
        .children((
            TextBlock::new()
                .text(label)
                .font_size(14.0)
                .opacity(0.65)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(0),
            TextBlock::new()
                .text(value)
                .font_size(14.0)
                .is_text_selection_enabled(true)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
        ))
        .into()
}
