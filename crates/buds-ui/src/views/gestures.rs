//! Gestures & long-press noise control cycle desktop detail page (`0x02` & `0x0A`).

use std::rc::Rc;
use std::time::Duration;

use buds_protocol::commands::config_id;
use buds_protocol::models::{
    GestureAction, GestureActionValue, GestureEntry, GestureSide, GestureType, NoiseCycleMask,
    NoiseMode,
};
use windows_reactor::{
    Border, ComboBox, Grid, GridLength, HorizontalAlignment, KeyedView, SelectorBar,
    SelectorBarItem, StackPanel, TextBlock, TextWrapping, Thickness, ToggleSwitch,
    VerticalAlignment, View, ViewContext, keyed,
};

use super::{
    BudsDashboard, GroupRow, TabBody, disconnected_empty_state, empty_state, glyphs, group_row,
    section_header, settings_card_group,
};

use crate::state::{AppMessage, AppState};

/// Uniform width for all gesture `ComboBox`es so longer labels like `"Noise cancellation"` and
/// `"Previous/next song"` align identically with shorter labels like `"None"`.
const GESTURE_COMBOBOX_WIDTH: f64 = 188.0;

pub(crate) fn render(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> TabBody {
    if !state.is_connected() {
        return TabBody::Centered(disconnected_empty_state(state, glyphs::GESTURES));
    }

    let has_gestures =
        state.can_write_config(config_id::GESTURE_REMAP) && !state.gestures.is_empty();
    let has_noise_cycle = state.can_write_config(config_id::GESTURE_NOISE_CYCLE)
        && (state.noise_cycle_left.is_some() || state.noise_cycle_right.is_some());

    if !has_gestures && !has_noise_cycle {
        if !state.initial_probe_done {
            return TabBody::Centered(super::loading_state("Loading gesture settings…"));
        }
        return TabBody::Centered(empty_state(
            glyphs::GESTURES,
            "No gesture settings available",
            "This earphone model doesn't expose gesture customization over Bluetooth.",
        ));
    }

    let active_side = state.active_gesture_side;

    let side_selector = SelectorBar::new()
        .horizontal_alignment(HorizontalAlignment::Left)
        .keyed_items([
            keyed(
                "gesture-side-left",
                SelectorBarItem::new()
                    .text("Left")
                    .is_selected(active_side == GestureSide::Left),
            ),
            keyed(
                "gesture-side-right",
                SelectorBarItem::new()
                    .text("Right")
                    .is_selected(active_side == GestureSide::Right),
            ),
        ])
        .on_selected_text_changed(ctx.callback(
            |selected: Option<Rc<str>>| match selected.as_deref() {
                Some("Left") => AppMessage::SelectGestureSide(GestureSide::Left),
                Some("Right") => AppMessage::SelectGestureSide(GestureSide::Right),
                _ => AppMessage::NoOp,
            },
        ));

    // Keep both Left and Right panels persistently mounted in the same Grid cell so switching
    // triggers an immediate WinUI 3 Composition cross-slide (outgoing slides out & fades while
    // incoming slides in & fades, matching Frame + SlideNavigationTransitionInfo) with zero
    // blank-out frame or control recreation.
    let slide_grid = Grid::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .keyed_children([
            render_side_panel(
                GestureSide::Left,
                active_side == GestureSide::Left,
                state,
                has_gestures,
                has_noise_cycle,
                ctx,
            ),
            render_side_panel(
                GestureSide::Right,
                active_side == GestureSide::Right,
                state,
                has_gestures,
                has_noise_cycle,
                ctx,
            ),
        ]);

    TabBody::Scrollable(vec![
        keyed("gestures-side-selector", side_selector),
        keyed("gestures-slide-grid", slide_grid),
    ])
}

#[allow(clippy::too_many_lines)]
fn render_side_panel(
    side: GestureSide,
    active: bool,
    state: &AppState,
    has_gestures: bool,
    has_noise_cycle: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> KeyedView {
    let side_key = match side {
        GestureSide::Left => "left",
        GestureSide::Right => "right",
    };

    let mut body_rows: Vec<KeyedView> = Vec::new();

    if has_gestures {
        body_rows.push(keyed(
            format!("gestures-touch-hdr-{side_key}"),
            section_header("Touch controls", true),
        ));

        let allow_low_latency = state.can_write_config(config_id::LOW_LATENCY);
        let mut gesture_rows: Vec<GroupRow> = Vec::new();

        for gesture in GestureType::DISPLAY_ORDER {
            let Some(entry) = state.gestures.iter().find(|e| e.gesture == gesture) else {
                continue;
            };
            let cloud_allowed = state
                .cloud_device
                .as_ref()
                .and_then(|d| d.gesture_allowed_actions(gesture));
            gesture_rows.push(group_row(
                format!(
                    "gesture-row-{}-{side_key}-{}",
                    gesture as u8, state.toggle_revert_gen
                ),
                gesture_row(
                    *entry,
                    side,
                    allow_low_latency,
                    cloud_allowed.as_deref(),
                    ctx,
                ),
            ));
        }

        body_rows.push(keyed(
            format!("gestures-touch-card-{side_key}"),
            settings_card_group(gesture_rows),
        ));
    }

    if has_noise_cycle {
        body_rows.push(keyed(
            format!("gestures-cycle-hdr-{side_key}"),
            section_header("Noise control cycle", !has_gestures),
        ));

        let long_press = state
            .gestures
            .iter()
            .find(|e| e.gesture == GestureType::LongPress);
        let side_uses_cycle = !has_gestures
            || long_press.is_none_or(|e| {
                e.action_for(side)
                    == Some(GestureActionValue::Known(GestureAction::NoiseControlCycle))
            });
        let side_mask = match side {
            GestureSide::Left => state.noise_cycle_left,
            GestureSide::Right => state.noise_cycle_right,
        };
        let side_enabled = side_mask.is_some() && side_uses_cycle;

        let cycle_rows: Vec<GroupRow> = vec![
            group_row(
                format!("cycle-row-anc-{side_key}-{}", state.toggle_revert_gen),
                noise_cycle_row(
                    side,
                    NoiseMode::Anc,
                    "Noise cancellation",
                    "Block external sounds",
                    side_mask,
                    side_enabled,
                    ctx,
                ),
            ),
            group_row(
                format!(
                    "cycle-row-transparency-{side_key}-{}",
                    state.toggle_revert_gen
                ),
                noise_cycle_row(
                    side,
                    NoiseMode::Transparency,
                    "Transparency",
                    "Allow external sounds",
                    side_mask,
                    side_enabled,
                    ctx,
                ),
            ),
            group_row(
                format!("cycle-row-off-{side_key}-{}", state.toggle_revert_gen),
                noise_cycle_row(
                    side,
                    NoiseMode::Off,
                    "Off",
                    "Turn off noise cancellation and transparency",
                    side_mask,
                    side_enabled,
                    ctx,
                ),
            ),
        ];

        body_rows.push(keyed(
            format!("gestures-cycle-card-{side_key}"),
            settings_card_group(cycle_rows),
        ));

        let long_press_editable =
            !has_gestures || long_press.is_none_or(|e| e.action_for(side).is_some());
        if let Some(helper_text) = if side_enabled {
            Some("Select at least two options")
        } else if long_press_editable && !side_uses_cycle {
            Some("Set Press and hold to Noise cancellation to customize these modes.")
        } else {
            None
        } {
            body_rows.push(keyed(
                format!("gestures-cycle-helper-{side_key}"),
                TextBlock::new()
                    .text(helper_text)
                    .font_size(12.0)
                    .text_wrapping(TextWrapping::WrapWholeWords)
                    .opacity(0.60)
                    .margin(Thickness::new(2.0, 4.0, 2.0, 0.0)),
            ));
        }
    }

    let inactive_x = match side {
        GestureSide::Left => -200.0,
        GestureSide::Right => 200.0,
    };

    keyed(
        format!("gestures-panel-{side_key}"),
        Border::new()
            .grid_row(0)
            .grid_column(0)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .is_hit_test_visible(active)
            .translation(if active { 0.0 } else { inactive_x }, 0.0)
            .opacity(if active { 1.0 } else { 0.0 })
            .translation_transition(Duration::from_millis(300))
            .opacity_transition(Duration::from_millis(if active { 250 } else { 150 }))
            .content(
                StackPanel::new()
                    .spacing(4.0)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .keyed_children(body_rows),
            ),
    )
}

fn gesture_row(
    entry: GestureEntry,
    side: GestureSide,
    allow_low_latency: bool,
    cloud_allowed: Option<&[u8]>,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let current = entry.action_for(side);
    let enabled = current.is_some();

    let label_col = StackPanel::new()
        .spacing(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(0)
        .children((
            TextBlock::new()
                .text(entry.gesture.label())
                .font_size(14.0)
                .opacity(if enabled { 1.0 } else { 0.45 }),
            TextBlock::new()
                .text(entry.gesture.description())
                .font_size(12.0)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .opacity(if enabled { 0.60 } else { 0.38 }),
        ));

    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(16.0)
        .children((
            label_col,
            side_action_picker(
                entry.gesture,
                side,
                current,
                allow_low_latency,
                cloud_allowed,
                ctx,
            ),
        ))
        .into()
}

fn side_action_picker(
    gesture: GestureType,
    side: GestureSide,
    current: Option<GestureActionValue>,
    allow_low_latency: bool,
    cloud_allowed: Option<&[u8]>,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let mut values: Vec<GestureActionValue> = if let Some(codes) = cloud_allowed {
        codes
            .iter()
            .copied()
            .map(GestureActionValue::from_u8)
            .filter(|v| {
                *v != GestureActionValue::Known(GestureAction::LowLatencyMode) || allow_low_latency
            })
            .collect()
    } else {
        gesture
            .allowed_actions()
            .iter()
            .copied()
            .filter(|a| *a != GestureAction::LowLatencyMode || allow_low_latency)
            .map(GestureActionValue::Known)
            .collect()
    };

    if let Some(cur) = current
        && !values.contains(&cur)
    {
        values.push(cur);
    }

    let selected_idx = current.and_then(|cur| values.iter().position(|v| *v == cur));
    let labels: Vec<String> = values.iter().map(|v| v.display_label()).collect();
    let raw_codes: Vec<u8> = values.iter().map(|v| v.as_u8()).collect();

    ComboBox::new()
        .placeholder_text("Unavailable")
        .width(GESTURE_COMBOBOX_WIDTH)
        .is_enabled(current.is_some())
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .items_source(labels)
        .selected_index(selected_idx)
        .grid_column(1)
        .on_selection_changed(ctx.callback(move |idx: Option<usize>| {
            let Some(action) = idx.and_then(|i| raw_codes.get(i).copied()) else {
                return AppMessage::NoOp;
            };
            if current.is_some_and(|cur| cur.as_u8() == action) {
                return AppMessage::NoOp;
            }
            AppMessage::SetGesture {
                gesture,
                side,
                action,
            }
        }))
        .into()
}

fn noise_cycle_row(
    side: GestureSide,
    mode: NoiseMode,
    title: &str,
    description: &str,
    mask: Option<NoiseCycleMask>,
    enabled: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let label_col = StackPanel::new()
        .spacing(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(0)
        .children((
            TextBlock::new()
                .text(title)
                .font_size(14.0)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .opacity(if enabled { 1.0 } else { 0.45 }),
            TextBlock::new()
                .text(description)
                .font_size(12.0)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .opacity(if enabled { 0.60 } else { 0.35 }),
        ));

    let toggle = ToggleSwitch::new()
        .is_on(mask.is_some_and(|m| m.is_mode_enabled(mode)))
        .is_enabled(enabled)
        .on_content("")
        .off_content("")
        .min_width(0.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(1)
        .on_toggled(ctx.callback(move |enabled| AppMessage::SetNoiseCycleMode {
            side,
            mode,
            enabled,
        }));

    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(16.0)
        .children((label_col, toggle))
        .into()
}
