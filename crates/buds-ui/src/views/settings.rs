//! More features desktop detail page (`DeviceSetMoreFragment` order).

use buds_protocol::commands::config_id;
use buds_protocol::models::{FindTarget, FitQuality, VoiceDetectionMode};
use windows_reactor::{
    Border, Brush, Button, ButtonStyle, Color, ComboBox, Expander, FontIcon, FontWeight, Grid,
    GridLength, HorizontalAlignment, KeyedView, Orientation, ProgressRing, StackPanel, TextBlock,
    TextWrapping, ThemeBrush, Thickness, VerticalAlignment, View, ViewContext, keyed,
};

use super::{
    BudsDashboard, COMBOBOX_MIN_WIDTH, GroupRow, ICON_COL_WIDTH, TabBody, bool_config_callback,
    disconnected_empty_state, glyphs, group_row, section_header, settings_card,
    settings_card_group, settings_icon_header, settings_icon_row, settings_toggle_row,
};
use crate::state::{AppMessage, AppState};

#[allow(clippy::too_many_lines)]
pub(crate) fn render(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> TabBody {
    if !state.is_connected() {
        return TabBody::Centered(disconnected_empty_state(state, glyphs::FEATURES));
    }

    let mut rows: Vec<KeyedView> = Vec::new();

    let has_features = state.supports_wear_detection()
        || state.can_write_config(config_id::AUTO_ANSWER_PHONE)
        || state.can_write_config(config_id::VOICE_DETECTION)
        || state.can_write_config(config_id::DUAL_CONNECTION)
        || state.can_write_config(config_id::LOW_LATENCY);

    if has_features {
        rows.push(keyed(
            "settings-features-hdr",
            section_header("Features", true),
        ));
    }

    if state.supports_wear_detection() {
        rows.push(keyed(
            format!("settings-wear-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::IN_EAR,
                "In-ear detection",
                "Pause audio when earphones are taken out and resume automatically when they're put back in",
                state.wear_detection,
                true,
                ctx.callback(AppMessage::SetWearDetection),
            ),
        ));
    }

    if state.can_write_config(config_id::AUTO_ANSWER_PHONE) {
        rows.push(keyed(
            format!("settings-auto-answer-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::AUTO_ANSWER,
                "Take calls automatically",
                "Incoming calls will be answered automatically when you put in earphones. Calls received when you're already wearing earphones must be answered manually.",
                state.auto_answer_phone,
                true,
                bool_config_callback(ctx, config_id::AUTO_ANSWER_PHONE),
            ),
        ));
    }

    if state.can_write_config(config_id::VOICE_DETECTION) {
        let modes = VoiceDetectionMode::ALL;
        let labels: Vec<String> = modes.iter().map(|m| m.label().to_string()).collect();
        let selected_idx = modes.iter().position(|&m| m == state.voice_detection);

        let voice_combo = ComboBox::new()
            .min_width(COMBOBOX_MIN_WIDTH)
            .items_source(labels)
            .selected_index(selected_idx)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2)
            .on_selection_changed(ctx.callback(move |idx: Option<usize>| {
                idx.and_then(|i| modes.get(i).copied())
                    .map_or(AppMessage::NoOp, AppMessage::SetVoiceDetection)
            }));

        rows.push(keyed(
            format!("settings-voice-detection-{}", state.toggle_revert_gen),
            settings_card(settings_icon_row(
                glyphs::VOICE_DETECTION,
                "Voice detection",
                "When noise cancellation is on, earphones will automatically switch to transparency for a short time when you're talking",
                true,
                voice_combo,
            )),
        ));
    }

    if state.can_write_config(config_id::DUAL_CONNECTION) {
        rows.push(keyed(
            format!("settings-dual-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::DUAL_CONNECTION,
                "Dual connection",
                "Turn on to connect your earphones to two Bluetooth devices simultaneously",
                state.dual_connection,
                true,
                bool_config_callback(ctx, config_id::DUAL_CONNECTION),
            ),
        ));
    }

    if state.can_write_config(config_id::LOW_LATENCY) {
        rows.push(keyed(
            format!("settings-low-latency-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::LOW_LATENCY,
                "Low latency",
                "Sync game audio and video for a low-latency experience",
                state.low_latency,
                true,
                bool_config_callback(ctx, config_id::LOW_LATENCY),
            ),
        ));
    }

    // Tools
    rows.push(keyed(
        "settings-tools-hdr",
        section_header("Tools", rows.is_empty()),
    ));

    let targets = [
        ("find-both", "Both earphones", FindTarget::Both),
        ("find-left", "Left earphone", FindTarget::Left),
        ("find-right", "Right earphone", FindTarget::Right),
    ];
    let find_rows: Vec<View> = targets
        .into_iter()
        .enumerate()
        .map(|(idx, (key_prefix, label, target))| {
            find_target_row(
                idx,
                key_prefix,
                label,
                target,
                state.find_ringing == Some(target),
                ctx,
            )
        })
        .collect();

    // Counteract WinUI 3 Expander's default StaticResource ExpanderContentPadding (16px)
    // so the action rows sit flush edge-to-edge inside ExpanderContent like Windows 11 Settings.
    let find_expander = Expander::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .is_expanded(state.find_expanded)
        .on_is_expanded_changed(ctx.callback(AppMessage::SetFindExpanded))
        .header(
            Border::new()
                .padding(Thickness::xy(0.0, 12.0))
                .min_height(58.0)
                .content(settings_icon_header(
                    glyphs::FIND_DEVICE,
                    "Find your earphones",
                    "Play an alarm to help locate your earphones",
                    true,
                )),
        )
        .content(
            StackPanel::new()
                .spacing(0.0)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .margin(Thickness::uniform(-16.0))
                .children(find_rows),
        );

    rows.push(keyed("settings-find", find_expander));

    if let Some(fit_kind) = state.fit_test_kind() {
        let fit_btn_label = if state.fit_testing {
            "Stop"
        } else if state.fit_result.is_some() {
            "Start over"
        } else {
            "Start"
        };
        let fit_btn = Button::new()
            .content(fit_btn_label)
            .min_width(88.0)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2)
            .on_click(ctx.message(if state.fit_testing {
                AppMessage::CancelFitTest
            } else {
                AppMessage::StartFitTest
            }));

        let header = settings_icon_row(
            glyphs::IN_EAR,
            fit_kind.title(),
            fit_kind.description(),
            true,
            fit_btn,
        );

        let mut fit_rows: Vec<GroupRow> = vec![group_row("fit-header", header)];
        if state.fit_testing {
            let status_row = StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(Thickness::new(ICON_COL_WIDTH + 16.0, 2.0, 0.0, 2.0))
                .children((
                    ProgressRing::new()
                        .is_active(true)
                        .width(16.0)
                        .height(16.0)
                        .vertical_alignment(VerticalAlignment::Center),
                    TextBlock::new()
                        .text("Testing… Keep the earphones in your ears.")
                        .font_size(12.0)
                        .opacity(0.75)
                        .text_wrapping(TextWrapping::WrapWholeWords)
                        .vertical_alignment(VerticalAlignment::Center),
                ));

            fit_rows.push(group_row("fit-status", status_row));
        } else if let Some((left, right)) = state.fit_result {
            let mut body_items: Vec<View> = vec![
                fit_result_line("Left", left, state.is_light_theme),
                fit_result_line("Right", right, state.is_light_theme),
            ];
            let summary = match (left, right) {
                (FitQuality::Good, FitQuality::Good) => Some("This fit works great for you!"),
                (FitQuality::Adjust, FitQuality::Good) => {
                    Some("Adjust or try a different left ear tip, and test again.")
                }
                (FitQuality::Good, FitQuality::Adjust) => {
                    Some("Adjust or try a different right ear tip, and test again.")
                }
                (FitQuality::Adjust, FitQuality::Adjust) => {
                    Some("Adjust or try a different ear tip, and test again.")
                }
                _ => None,
            };
            if let Some(note) = summary {
                body_items.push(
                    TextBlock::new()
                        .text(note)
                        .font_size(12.0)
                        .text_wrapping(TextWrapping::WrapWholeWords)
                        .opacity(0.65)
                        .margin(Thickness::new(0.0, 2.0, 0.0, 0.0))
                        .into(),
                );
            }

            let results_block = StackPanel::new()
                .spacing(6.0)
                .margin(Thickness::new(ICON_COL_WIDTH + 16.0, 2.0, 0.0, 2.0))
                .children(body_items);

            fit_rows.push(group_row("fit-results", results_block));
        }

        rows.push(keyed("settings-fit-test", settings_card_group(fit_rows)));
    }

    if state.supports_rename() {
        rows.push(keyed(
            "settings-other-hdr",
            section_header("Other", rows.is_empty()),
        ));

        let rename_btn = Button::new()
            .content("Rename")
            .min_width(88.0)
            .is_enabled(!state.rename_in_flight)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2)
            .on_click(ctx.message(AppMessage::StartRenameDevice));

        rows.push(keyed(
            "settings-rename",
            settings_card(settings_icon_row(
                glyphs::RENAME,
                "Rename earphones",
                &state.device_name,
                !state.rename_in_flight,
                rename_btn,
            )),
        ));
    }

    TabBody::Scrollable(rows)
}

fn find_target_row(
    idx: usize,
    key_prefix: &str,
    label: &str,
    target: FindTarget,
    active: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let label_tb = TextBlock::new()
        .text(label)
        .font_size(14.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(0);

    let row_content = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(12.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .keyed_children([
            keyed(format!("{key_prefix}-label"), label_tb),
            find_target_button(key_prefix, target, active, ctx),
        ]);

    let mut row = Border::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::new(
            16.0 + ICON_COL_WIDTH + 16.0,
            10.0,
            16.0,
            10.0,
        ))
        .content(row_content);
    if idx > 0 {
        row = row
            .border_brush(Brush::Theme(ThemeBrush::CardStroke))
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0));
    }
    row.into()
}

fn find_target_button(
    key_prefix: &str,
    target: FindTarget,
    active: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> KeyedView {
    let content = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .children((
            FontIcon::new()
                .glyph(if active {
                    glyphs::STOP
                } else {
                    glyphs::SPEAKER
                })
                .font_size(13.0)
                .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(if active { "Stop" } else { "Play" })
                .font_size(13.0)
                .vertical_alignment(VerticalAlignment::Center),
        ));

    let mut btn = Button::new()
        .min_width(88.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(1)
        .content(content)
        .on_click(ctx.message(AppMessage::RequestFindDevice(target)));
    if active {
        btn = btn.style(ButtonStyle::Accent);
    }
    keyed(format!("{key_prefix}-{active}"), btn)
}

fn fit_status_brush(quality: FitQuality, is_light_theme: bool) -> Option<Brush> {
    match quality {
        // WinUI 3 SystemFillColorSuccessBrush (#0F7B0F light / #6CCB5F dark).
        FitQuality::Good => Some(Brush::Solid(if is_light_theme {
            Color::rgb(0x0F, 0x7B, 0x0F)
        } else {
            Color::rgb(0x6C, 0xCB, 0x5F)
        })),
        // WinUI 3 SystemFillColorCautionBrush (#9D5D00 light / #FCE100 dark).
        FitQuality::Adjust => Some(Brush::Solid(if is_light_theme {
            Color::rgb(0x9D, 0x5D, 0x00)
        } else {
            Color::rgb(0xFC, 0xE1, 0x00)
        })),
        FitQuality::Unknown => None,
    }
}

fn fit_result_line(side: &str, quality: FitQuality, is_light_theme: bool) -> View {
    let (glyph, label) = match quality {
        FitQuality::Good => ("\u{E73E}", "Good fit"),
        FitQuality::Adjust => ("\u{E7BA}", "Bad fit"),
        FitQuality::Unknown => (glyphs::INFO, "Not detected"),
    };

    let mut icon = FontIcon::new()
        .glyph(glyph)
        .font_size(13.0)
        .vertical_alignment(VerticalAlignment::Center);
    if let Some(brush) = fit_status_brush(quality, is_light_theme) {
        icon = icon.foreground(brush);
    } else {
        icon = icon.opacity(0.65);
    }

    let mut status_text = TextBlock::new()
        .text(label)
        .font_size(13.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .vertical_alignment(VerticalAlignment::Center);
    if quality == FitQuality::Unknown {
        status_text = status_text.opacity(0.65);
    }

    let side_and_status = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(4.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            TextBlock::new()
                .text(format!("{side}:"))
                .font_size(13.0)
                .opacity(0.72)
                .vertical_alignment(VerticalAlignment::Center),
            status_text,
        ));

    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((icon, side_and_status))
        .into()
}
