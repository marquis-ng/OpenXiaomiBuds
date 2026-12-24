//! Noise control desktop detail page matching Xiaomi Earbuds `NoiseReductionView` rules:
//! - Handles BOTH stepless/multi-level ANC sliders (`AncDepthControl::Slider`, e.g. 20-level P76)
//!   and discrete 3-/4-level ANC buttons (`AncDepthControl::Discrete`, e.g. Redmi Buds 5/6 Pro)
//! - Auto-ANC (`Smart noise cancellation` `0x66` or `Adaptive noise cancellation` `0x25`) sits
//!   above manual depth and disables manual adjustment when enabled
//! - Immersive commute (`0x67`) remains accessible regardless of current noise mode

use buds_protocol::commands::config_id;
use buds_protocol::models::{AncDepthControl, CommuteMode, NoiseMode};
use windows_reactor::{
    Button, ButtonStyle, FontIcon, FontWeight, Grid, GridLength, HorizontalAlignment, KeyedView,
    Orientation, Slider, StackPanel, TextBlock, VerticalAlignment, View, ViewContext, keyed,
};

use super::{
    BudsDashboard, TabBody, bool_config_callback, compact_segment_keyed, disconnected_empty_state,
    glyphs, section_header, segmented_track, settings_card, settings_option_card,
    settings_toggle_row,
};
use crate::state::{AppMessage, AppState};

#[allow(clippy::too_many_lines)]
pub(crate) fn render(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> TabBody {
    if !state.is_connected() {
        return TabBody::Centered(disconnected_empty_state(state, glyphs::EARBUDS));
    }

    let mode_ready =
        state.initial_probe_done || state.verified_configs.contains(&config_id::NOISE_LEVEL);
    let segmented_modes = Grid::new()
        .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
        .column_spacing(4.0)
        .keyed_children([
            segment_button_keyed(
                "mode-anc",
                glyphs::EARBUDS,
                "Noise cancellation",
                mode_ready && state.noise_mode == NoiseMode::Anc,
                mode_ready,
                0,
                ctx.message(AppMessage::SetNoiseMode(NoiseMode::Anc)),
            ),
            segment_button_keyed(
                "mode-trans",
                glyphs::TRANSPARENCY,
                "Transparency",
                mode_ready && state.noise_mode == NoiseMode::Transparency,
                mode_ready,
                1,
                ctx.message(AppMessage::SetNoiseMode(NoiseMode::Transparency)),
            ),
            segment_button_keyed(
                "mode-off",
                glyphs::OFF,
                "Off",
                mode_ready && state.noise_mode == NoiseMode::Off,
                mode_ready,
                2,
                ctx.message(AppMessage::SetNoiseMode(NoiseMode::Off)),
            ),
        ]);

    let mut rows: Vec<KeyedView> = vec![
        keyed("noise-mode-hdr", section_header("Mode", true)),
        keyed("noise-mode-bar", segmented_track(segmented_modes)),
    ];

    if state.noise_mode == NoiseMode::Anc {
        rows.push(keyed(
            "anc-hdr",
            section_header("Noise cancellation", false),
        ));

        // Official NoiseReductionView places Smart/Adaptive ANC above manual depth and disables
        // manual depth whenever either auto-ANC mode is active.
        if state.can_write_config(config_id::SMART_DENOISE) {
            rows.push(keyed(
                format!("anc-smart-{}", state.toggle_revert_gen),
                settings_toggle_row(
                    glyphs::SMART_ANC,
                    "Smart noise cancellation",
                    "",
                    state.smart_denoise,
                    true,
                    bool_config_callback(ctx, config_id::SMART_DENOISE),
                ),
            ));
        }

        let can_auto_noise = if state.uses_legacy_adaptive_anc() {
            state.can_write_config(config_id::NOISE_LEVEL)
        } else {
            state.can_write_config(config_id::AUTO_NOISE)
        };
        if can_auto_noise {
            rows.push(keyed(
                format!("anc-adaptive-{}", state.toggle_revert_gen),
                settings_toggle_row(
                    glyphs::ADAPTIVE_ANC,
                    "Adaptive noise cancellation",
                    "",
                    state.auto_noise,
                    true,
                    bool_config_callback(ctx, config_id::AUTO_NOISE),
                ),
            ));
        }

        if state.can_write_config(config_id::NOISE_LEVEL)
            && let Some(anc_depth) = state.anc_depth_control()
        {
            let manual_enabled = !state.smart_denoise && !state.auto_noise;
            let depth_key = match &anc_depth {
                AncDepthControl::Slider(_) => {
                    format!("anc-depth-slider-{}", state.slider_revert_gen)
                }
                AncDepthControl::Discrete(_) => "anc-depth-discrete".to_string(),
            };
            rows.push(keyed(
                depth_key,
                render_anc_depth_card(anc_depth, state.anc_level, manual_enabled, ctx),
            ));
        }

        if state.can_write_config(config_id::PERSONALIZED_ANC) {
            rows.push(keyed(
                format!("anc-personalized-{}", state.toggle_revert_gen),
                settings_toggle_row(
                    glyphs::PERSONALIZED_ANC,
                    "Personalized noise cancellation",
                    "",
                    state.personalized_anc,
                    true,
                    bool_config_callback(ctx, config_id::PERSONALIZED_ANC),
                ),
            ));
        }
    } else if state.noise_mode == NoiseMode::Transparency
        && state.can_write_config(config_id::NOISE_LEVEL)
    {
        let mut trans_levels = state.transparency_levels();
        // Preserve visibility if firmware reports transparency level 3 ("Enhance voice+").
        if state.transparency_level == 3 && !trans_levels.iter().any(|(w, _)| *w == 3) {
            trans_levels.push((3, "Enhance voice+".to_string()));
        }
        if trans_levels.len() > 1 {
            rows.push(keyed("trans-hdr", section_header("Transparency", false)));

            let cols = vec![GridLength::STAR; trans_levels.len()];
            let trans_btns: Vec<KeyedView> = trans_levels
                .iter()
                .enumerate()
                .map(|(idx, (wire, label))| {
                    compact_segment_keyed(
                        &format!("trans-{wire}"),
                        label,
                        state.transparency_level == *wire,
                        true,
                        i32::try_from(idx).unwrap_or(0),
                        ctx.message(AppMessage::SetNoiseLevel(*wire)),
                    )
                })
                .collect();

            let trans_grid = Grid::new()
                .columns(cols)
                .column_spacing(4.0)
                .keyed_children(trans_btns);

            rows.push(keyed(
                "trans-card",
                settings_option_card("Transparency", "Allow external sounds", true, trans_grid),
            ));
        }
    }

    // Immersive commute (0x67): top-level card, visible whenever supported & connected.
    if state.can_write_config(config_id::COMMUTING_IMMERSE) {
        rows.push(keyed("commute-hdr", section_header("Commute", false)));
        let commute_grid = Grid::new()
            .columns([
                GridLength::STAR,
                GridLength::STAR,
                GridLength::STAR,
                GridLength::STAR,
            ])
            .column_spacing(4.0)
            .keyed_children([
                compact_segment_keyed(
                    "commute-off",
                    "Off",
                    state.commute_mode == CommuteMode::Off,
                    true,
                    0,
                    ctx.message(AppMessage::SetCommuteMode(CommuteMode::Off)),
                ),
                compact_segment_keyed(
                    "commute-flight",
                    "Airplane",
                    state.commute_mode == CommuteMode::Flight,
                    true,
                    1,
                    ctx.message(AppMessage::SetCommuteMode(CommuteMode::Flight)),
                ),
                compact_segment_keyed(
                    "commute-subway",
                    "Public transit",
                    state.commute_mode == CommuteMode::Subway,
                    true,
                    2,
                    ctx.message(AppMessage::SetCommuteMode(CommuteMode::Subway)),
                ),
                compact_segment_keyed(
                    "commute-rail",
                    "Train",
                    state.commute_mode == CommuteMode::HighSpeedRail,
                    true,
                    3,
                    ctx.message(AppMessage::SetCommuteMode(CommuteMode::HighSpeedRail)),
                ),
            ]);

        rows.push(keyed(
            "commute-card",
            settings_option_card(
                "Immersive commute",
                "Noise cancellation paired with soothing sounds for a calmer commute",
                true,
                commute_grid,
            ),
        ));
    }

    TabBody::Scrollable(rows)
}

fn render_anc_depth_card(
    anc_depth: AncDepthControl,
    current_level: u8,
    manual_enabled: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    match anc_depth {
        AncDepthControl::Slider(levels) => {
            render_anc_slider_card(levels, current_level, manual_enabled, ctx)
        }
        AncDepthControl::Discrete(levels) => {
            render_anc_discrete_card(&levels, current_level, manual_enabled, ctx)
        }
    }
}

fn render_anc_slider_card(
    levels: Vec<u8>,
    current_level: u8,
    manual_enabled: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let max_idx = levels.len().saturating_sub(1);
    let current_idx = levels
        .iter()
        .position(|&w| w == current_level)
        .unwrap_or_else(|| usize::from(current_level).min(max_idx));
    let level_label = format!("{} / {}", current_idx + 1, levels.len());
    let levels_vec = levels;

    let header = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .children((
            TextBlock::new()
                .text("Adjust noise cancellation")
                .font_size(14.0)
                .opacity(if manual_enabled { 1.0 } else { 0.45 })
                .grid_column(0),
            TextBlock::new()
                .text(level_label)
                .font_size(12.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .opacity(if manual_enabled { 0.75 } else { 0.38 })
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
        ));

    #[allow(clippy::cast_precision_loss)]
    let max_display = levels_vec.len().max(1) as f64;
    #[allow(clippy::cast_precision_loss)]
    let slider = Slider::new()
        .minimum(1.0)
        .maximum(max_display)
        .step_frequency(1.0)
        .value((current_idx + 1) as f64)
        .is_enabled(manual_enabled)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .on_value_changed(ctx.callback(move |val: f64| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let display = val.round().clamp(1.0, max_display) as usize;
            let idx = display.saturating_sub(1);
            if idx == current_idx {
                return AppMessage::NoOp;
            }
            levels_vec
                .get(idx)
                .copied()
                .map_or(AppMessage::NoOp, AppMessage::SetNoiseLevel)
        }));

    let endpoints = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .children((
            TextBlock::new()
                .text("Light")
                .font_size(12.0)
                .opacity(if manual_enabled { 0.65 } else { 0.35 })
                .grid_column(0),
            TextBlock::new()
                .text("Deep")
                .font_size(12.0)
                .opacity(if manual_enabled { 0.65 } else { 0.35 })
                .horizontal_alignment(HorizontalAlignment::Right)
                .grid_column(1),
        ));

    settings_card(
        StackPanel::new()
            .spacing(6.0)
            .children((header, slider, endpoints)),
    )
}

fn render_anc_discrete_card(
    levels: &[(u8, String)],
    current_level: u8,
    manual_enabled: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let cols = vec![GridLength::STAR; levels.len()];
    let depth_btns: Vec<KeyedView> = levels
        .iter()
        .enumerate()
        .map(|(idx, (wire, label))| {
            compact_segment_keyed(
                &format!("anc-lvl-{wire}"),
                label,
                current_level == *wire,
                manual_enabled,
                i32::try_from(idx).unwrap_or(0),
                ctx.message(AppMessage::SetNoiseLevel(*wire)),
            )
        })
        .collect();

    let depth_grid = Grid::new()
        .columns(cols)
        .column_spacing(4.0)
        .keyed_children(depth_btns);

    settings_option_card("Adjust noise cancellation", "", manual_enabled, depth_grid)
}

fn segment_button_keyed(
    key_prefix: &str,
    glyph: &str,
    label: &str,
    active: bool,
    enabled: bool,
    col: i32,
    on_click: impl windows_reactor::IntoUnitCallback,
) -> KeyedView {
    let content = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .children((
            FontIcon::new()
                .glyph(glyph)
                .font_size(14.0)
                .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(label)
                .font_size(13.0)
                .text_trimming(windows_reactor::TextTrimming::CharacterEllipsis)
                .max_lines(1)
                .font_weight(if active {
                    FontWeight::SEMI_BOLD
                } else {
                    FontWeight::NORMAL
                })
                .vertical_alignment(VerticalAlignment::Center),
        ));

    let btn = Button::new()
        .style(if active {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Subtle
        })
        .is_enabled(enabled)
        .min_height(34.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .grid_column(col)
        .content(content)
        .on_click(on_click);
    keyed(format!("{key_prefix}-{active}"), btn)
}
