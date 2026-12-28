//! Sound page (desktop detail pane):
//! - Equalizer `Audio balance` uses a right-aligned Fluent `ComboBox` (`Balanced sound`, `Enhance bass`,
//!   `Enhance treble`, `Enhance voice`, `Custom`)
//! - Selecting `Custom` reveals the vertical Custom EQ (`0x37`) graphic equalizer (10 bands by
//!   default, horizontally scrollable when a model exposes >10 bands) + Reset
//! - Dimensional audio (`0x1D`/`0x1E`), Audio mode (`0x68`), Head tracking, Scene rendering (`0x36`),
//!   Immersive sound (`0x24`), Immersive sound prompts (`0x3A`), Notification sound volume (`0xA1`)
//! - Adaptive audio: Adaptive sound (`0x29`), Adaptive volume (`0x48`), Enhanced sound (`0x59`)

use buds_protocol::commands::config_id;
use buds_protocol::models::{EqBand, EqPreset, NotificationVolume, SoundScene, SpatialAudioMode};
use windows_reactor::{
    Button, ButtonStyle, ComboBox, FontWeight, Grid, GridLength, HorizontalAlignment, KeyedView,
    Orientation, ScrollView, ScrollingContentOrientation, ScrollingScrollBarVisibility, Slider,
    StackPanel, TextBlock, TextWrapping, Thickness, VerticalAlignment, View, ViewContext, keyed,
};

use super::{
    BudsDashboard, COMBOBOX_MIN_WIDTH, GroupRow, TabBody, bool_config_callback,
    compact_segment_keyed, default_custom_eq_bands, disconnected_empty_state, empty_state, glyphs,
    group_row, section_header, settings_card, settings_card_group, settings_icon_row,
    settings_option_card, settings_toggle_row,
};
use crate::state::{AppMessage, AppState};

#[allow(clippy::too_many_lines)]
pub(crate) fn render(state: &AppState, ctx: &mut ViewContext<BudsDashboard>) -> TabBody {
    if !state.is_connected() {
        return TabBody::Centered(disconnected_empty_state(state, glyphs::SOUND));
    }

    let mut rows: Vec<KeyedView> = Vec::new();

    if state.can_write_config(config_id::EQ_PRESET) {
        rows.push(keyed("audio-eq-hdr", section_header("Equalizer", true)));

        let mut preset_vec = state.eq_presets();
        let active_preset = if state.eq_preset == EqPreset::BalancedAlt
            && !preset_vec.contains(&EqPreset::BalancedAlt)
            && preset_vec.contains(&EqPreset::Balanced)
        {
            EqPreset::Balanced
        } else {
            state.eq_preset
        };
        if !preset_vec
            .iter()
            .any(|p| p.label() == active_preset.label())
        {
            preset_vec.push(active_preset);
        }

        let labels: Vec<String> = preset_vec.iter().map(|p| p.label().to_string()).collect();
        let selected_idx = preset_vec
            .iter()
            .position(|p| p.label() == active_preset.label());
        let callback_presets = preset_vec;

        let spatial_blocks_eq = state.spatial.spatial_enabled() && state.spatial_blocks_eq();
        let eq_enabled = !spatial_blocks_eq;

        let combo = ComboBox::new()
            .min_width(COMBOBOX_MIN_WIDTH)
            .is_enabled(eq_enabled)
            .items_source(labels)
            .selected_index(selected_idx)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2)
            .on_selection_changed(ctx.callback(move |idx: Option<usize>| {
                idx.and_then(|i| callback_presets.get(i).copied())
                    .map_or(AppMessage::NoOp, AppMessage::SetEqPreset)
            }));

        let preset_subtitle = if spatial_blocks_eq {
            "Audio balance can't be selected when using dimensional audio"
        } else {
            ""
        };
        let preset_row = settings_icon_row(
            glyphs::EQUALIZER,
            "Audio balance",
            preset_subtitle,
            eq_enabled,
            combo,
        );

        // Always wrap in a keyed group so toggling Custom EQ never remounts preset_row/ComboBox,
        // while still remounting on `toggle_revert_gen` if firmware rejects a preset change.
        let mut eq_card_rows: Vec<GroupRow> = vec![group_row(
            format!("eq-preset-row-{}", state.toggle_revert_gen),
            preset_row,
        )];
        if active_preset == EqPreset::Personalized && state.can_write_config(config_id::CUSTOM_EQ) {
            let eq_ready = eq_enabled && state.custom_eq.is_some();
            eq_card_rows.push(group_row(
                "eq-editor",
                render_custom_eq_editor(state, eq_ready, ctx),
            ));
        }

        rows.push(keyed("audio-eq-card", settings_card_group(eq_card_rows)));
    }

    let mut modes = state.spatial_audio_modes();
    let show_audio_mode =
        modes.len() > 1 && state.can_write_config(config_id::DOLBY_AUDIO_SPATIAL_MODE);
    let has_dimensional = state.can_write_config(config_id::VIRTUAL_SURROUND)
        || state.can_write_config(config_id::SPATIAL_AUDIO)
        || show_audio_mode
        || state.can_write_config(config_id::SCENE_RENDERING)
        || state.can_write_config(config_id::NOTIFICATION_SOUND)
        || state.can_write_config(config_id::NOTIFICATION_VOLUME);

    if has_dimensional {
        rows.push(keyed(
            "audio-dim-hdr",
            section_header("Dimensional audio", rows.is_empty()),
        ));
    }

    if state.can_write_config(config_id::VIRTUAL_SURROUND) {
        rows.push(keyed(
            format!("audio-virtual-surround-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::SURROUND,
                "Immersive sound",
                "Increases ambience when watching movies. This feature doesn't work with LDAC.",
                state.virtual_surround,
                true,
                ctx.callback(AppMessage::SetVirtualSurround),
            ),
        ));
    }

    if state.can_write_config(config_id::SPATIAL_AUDIO) {
        rows.push(keyed(
            format!("audio-spatial-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::SPATIAL,
                "Dimensional audio",
                "Increase immersion and sense of space when using earphones",
                state.spatial.spatial_enabled(),
                true,
                ctx.callback(AppMessage::SetSpatialAudio),
            ),
        ));
    }

    let spatial_on = state.spatial.spatial_enabled();
    let is_xiaomi_mode = state.spatial_audio_mode == SpatialAudioMode::Xiaomi;

    if show_audio_mode {
        if !modes.contains(&state.spatial_audio_mode) {
            modes.push(state.spatial_audio_mode);
        }
        let mode_labels: Vec<String> = modes.iter().map(|m| m.label().to_string()).collect();
        let mode_idx = modes.iter().position(|&m| m == state.spatial_audio_mode);
        let mode_combo = ComboBox::new()
            .min_width(COMBOBOX_MIN_WIDTH)
            .items_source(mode_labels)
            .selected_index(mode_idx)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2)
            .on_selection_changed(ctx.callback(move |idx: Option<usize>| {
                idx.and_then(|i| modes.get(i).copied())
                    .map_or(AppMessage::NoOp, AppMessage::SetSpatialAudioMode)
            }));

        rows.push(keyed(
            format!("audio-spatial-mode-{}", state.toggle_revert_gen),
            settings_card(settings_icon_row(
                glyphs::AUDIO_MODE,
                "Audio mode",
                "",
                true,
                mode_combo,
            )),
        ));
    }

    if spatial_on && is_xiaomi_mode && state.supports_head_tracking() {
        rows.push(keyed(
            format!("audio-head-tracking-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::HEAD_TRACKING,
                "Track head movement",
                "Experience enhanced sense of space and direction for supported audio and video",
                state.spatial.head_tracking_enabled(),
                true,
                ctx.callback(AppMessage::SetHeadTracking),
            ),
        ));
    }

    if spatial_on && is_xiaomi_mode && state.can_write_config(config_id::SCENE_RENDERING) {
        let scene_row = |items: &[(SoundScene, &str)], ctx: &mut ViewContext<BudsDashboard>| {
            let cols: Vec<GridLength> = items.iter().map(|_| GridLength::STAR).collect();
            let btns: Vec<KeyedView> = items
                .iter()
                .enumerate()
                .map(|(idx, &(scene, label))| {
                    compact_segment_keyed(
                        &format!("scene-{}", scene as u8),
                        label,
                        state.scene == Some(scene),
                        true,
                        i32::try_from(idx).unwrap_or(0),
                        ctx.message(AppMessage::SetScene(Some(scene))),
                    )
                })
                .collect();
            Grid::new()
                .columns(cols)
                .column_spacing(4.0)
                .keyed_children(btns)
        };

        let scene_label = |scene: SoundScene| match scene {
            SoundScene::Standard => "Standard",
            SoundScene::Music => "Music",
            SoundScene::Video => "Video",
            SoundScene::Game => "Game",
            SoundScene::Audiobook => "Audiobooks",
        };
        let mut scenes = state.supported_scenes();
        if let Some(active) = state.scene
            && !scenes.contains(&active)
        {
            scenes.push(active);
        }
        let labeled: Vec<(SoundScene, &str)> =
            scenes.into_iter().map(|s| (s, scene_label(s))).collect();
        let scene_content: View = if labeled.len() <= 5 {
            scene_row(&labeled, ctx).into()
        } else {
            let split = labeled.len().div_ceil(2);
            let top = scene_row(&labeled[..split], ctx);
            let bottom = scene_row(&labeled[split..], ctx);
            StackPanel::new()
                .spacing(4.0)
                .children((top, bottom))
                .into()
        };

        rows.push(keyed(
            "audio-scene",
            settings_option_card(
                "Scene rendering",
                "Adjust the equalizer independently depending on the situation",
                true,
                scene_content,
            ),
        ));
    }

    if state.can_write_config(config_id::NOTIFICATION_SOUND) {
        rows.push(keyed(
            format!("audio-notif-sound-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::PROMPTS,
                "Immersive sound prompts",
                "Increased sense of space for ringtones and notification tones when wearing earphones",
                state.notification_sound,
                true,
                bool_config_callback(ctx, config_id::NOTIFICATION_SOUND),
            ),
        ));
    }

    if state.can_write_config(config_id::NOTIFICATION_VOLUME) {
        let vol = state.notification_volume.unwrap_or_default();
        rows.push(keyed(
            format!("audio-notif-volume-{}", state.slider_revert_gen),
            render_notification_volume_card(vol, ctx),
        ));
    }

    let has_adaptive = state.can_write_config(config_id::ADAPTIVE_SENSE)
        || state.can_write_config(config_id::ADAPTIVE_VOLUME)
        || state.can_write_config(config_id::ENHANCED_SOUND);
    if has_adaptive {
        rows.push(keyed(
            "audio-adaptive-hdr",
            section_header("Adaptive audio", rows.is_empty()),
        ));
    }

    if state.can_write_config(config_id::ADAPTIVE_SENSE) {
        rows.push(keyed(
            format!("audio-adaptive-sense-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::ADAPTIVE_SOUND,
                "Adaptive sound",
                "Automatically adjust sound based on your ear shape and environment",
                state.adaptive_sense,
                true,
                bool_config_callback(ctx, config_id::ADAPTIVE_SENSE),
            ),
        ));
    }

    if state.can_write_config(config_id::ADAPTIVE_VOLUME) {
        rows.push(keyed(
            format!("audio-adaptive-volume-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::ADAPTIVE_VOLUME,
                "Adaptive volume",
                "Automatically adjust audio volume according to the level of ambient noise in the environment",
                state.adaptive_volume,
                true,
                bool_config_callback(ctx, config_id::ADAPTIVE_VOLUME),
            ),
        ));
    }

    if state.can_write_config(config_id::ENHANCED_SOUND) {
        let (title, subtitle) = if state.is_o74() {
            (
                "Adaptive volume",
                "Automatically adjust volume based on your surroundings",
            )
        } else {
            (
                "Enhanced sound",
                "Automatically adjust sound based on your surroundings",
            )
        };
        rows.push(keyed(
            format!("audio-enhanced-sound-{}", state.toggle_revert_gen),
            settings_toggle_row(
                glyphs::ENHANCED_SOUND,
                title,
                subtitle,
                state.enhanced_sound,
                true,
                bool_config_callback(ctx, config_id::ENHANCED_SOUND),
            ),
        ));
    }

    if rows.is_empty() {
        if !state.initial_probe_done {
            return TabBody::Centered(super::loading_state("Loading audio settings…"));
        }
        return TabBody::Centered(empty_state(
            glyphs::SOUND,
            "No audio settings available",
            "This earphone model doesn't expose equalizer or dimensional audio controls.",
        ));
    }

    TabBody::Scrollable(rows)
}

fn render_notification_volume_card(
    vol: NotificationVolume,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    let min_val = f64::from(vol.min);
    let max_val = f64::from(vol.max.max(vol.min.saturating_add(1)));
    let current = vol.current.clamp(vol.min, vol.max);
    let readout = format!("{current}%");

    let header = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .children((
            TextBlock::new()
                .text("Notification sound volume")
                .font_size(14.0)
                .grid_column(0),
            TextBlock::new()
                .text(readout)
                .font_size(12.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .opacity(0.75)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
        ));

    let subtitle = TextBlock::new()
        .text("Adjust the volume of the earphones' built-in notification sound")
        .font_size(12.0)
        .text_wrapping(TextWrapping::WrapWholeWords)
        .opacity(0.65);

    let slider = Slider::new()
        .minimum(min_val)
        .maximum(max_val)
        .step_frequency(1.0)
        .value(f64::from(current))
        .is_enabled(vol.max > vol.min)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .on_value_changed(ctx.callback(move |val: f64| {
            #[allow(clippy::cast_sign_loss)]
            let next = val.round().clamp(min_val, max_val) as u8;
            if next == current {
                return AppMessage::NoOp;
            }
            AppMessage::SetNotificationVolume(next)
        }));

    settings_card(StackPanel::new().spacing(6.0).children((
        StackPanel::new().spacing(2.0).children((header, subtitle)),
        slider,
    )))
}

fn render_custom_eq_editor(
    state: &AppState,
    enabled: bool,
    ctx: &mut ViewContext<BudsDashboard>,
) -> View {
    const SLIDER_HEIGHT: f64 = 148.0;

    let fallback_bands = default_custom_eq_bands();
    let (bands, bound) = match &state.custom_eq {
        Some(eq) if !eq.bands.is_empty() => (eq.bands.as_slice(), eq.gain_bound),
        Some(eq) => (fallback_bands.as_slice(), eq.gain_bound),
        None => (fallback_bands.as_slice(), 10),
    };
    let bound_f64 = f64::from(bound);

    let header = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .children((
            StackPanel::new()
                .spacing(2.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(0)
                .children((
                    TextBlock::new()
                        .text("Custom")
                        .font_size(13.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text(format!("±{bound} dB · Frequency (Hz)"))
                        .font_size(12.0)
                        .opacity(0.6),
                )),
            Button::new()
                .style(ButtonStyle::Subtle)
                .content("Reset")
                .is_enabled(enabled)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .on_click(ctx.message(AppMessage::RequestResetCustomEq)),
        ));

    // 2D Grid: row 0 = gain readouts, row 1 = dB scale + vertical sliders, row 2 = frequency labels.
    // Keeps dB scale locked to slider row regardless of Windows text scaling.
    let mut columns = Vec::with_capacity(bands.len() + 1);
    columns.push(GridLength::Auto);
    columns.extend(std::iter::repeat_n(GridLength::STAR, bands.len()));

    let mut grid_items = Vec::with_capacity(bands.len() * 3 + 1);
    grid_items.push(keyed(
        "eq-db-scale",
        render_eq_db_scale(bound, SLIDER_HEIGHT),
    ));
    for (idx, band) in bands.iter().enumerate() {
        push_eq_band_cells(
            &mut grid_items,
            idx,
            *band,
            bound_f64,
            SLIDER_HEIGHT,
            enabled,
            state.slider_revert_gen,
            ctx,
        );
    }

    let bands_grid = Grid::new()
        .rows([
            GridLength::Auto,
            GridLength::Pixel(SLIDER_HEIGHT),
            GridLength::Auto,
        ])
        .columns(columns)
        .row_spacing(4.0)
        .column_spacing(2.0)
        .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
        .keyed_children(grid_items);

    // For <= 10 bands, render directly so STAR columns distribute evenly across the card width
    // (wrapping a STAR-column Grid in a horizontal ScrollView collapses STAR to min_width).
    let bands_view: View = if bands.len() <= 10 {
        bands_grid.into()
    } else {
        ScrollView::new()
            .content_orientation(ScrollingContentOrientation::Horizontal)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .content(bands_grid)
            .into()
    };

    StackPanel::new()
        .spacing(8.0)
        .children((header, bands_view))
        .into()
}

fn render_eq_db_scale(bound: u8, slider_height: f64) -> Grid {
    Grid::new()
        .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
        .height(slider_height)
        .margin(Thickness::new(0.0, 8.0, 6.0, 8.0))
        .grid_row(1)
        .grid_column(0)
        .children((
            TextBlock::new()
                .text(format!("+{bound}"))
                .font_size(12.0)
                .opacity(0.55)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Top)
                .grid_row(0),
            TextBlock::new()
                .text("0")
                .font_size(12.0)
                .opacity(0.55)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_row(1),
            TextBlock::new()
                .text(format!("-{bound}"))
                .font_size(12.0)
                .opacity(0.55)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Bottom)
                .grid_row(2),
        ))
}

#[allow(clippy::too_many_arguments)]
fn push_eq_band_cells(
    items: &mut Vec<KeyedView>,
    idx: usize,
    band: EqBand,
    bound_f64: f64,
    slider_height: f64,
    enabled: bool,
    slider_revert_gen: u64,
    ctx: &mut ViewContext<BudsDashboard>,
) {
    let freq_text = if band.freq_hz >= 1000 {
        if band.freq_hz.is_multiple_of(1000) {
            format!("{}k", band.freq_hz / 1000)
        } else {
            format!("{:.1}k", f64::from(band.freq_hz) / 1000.0)
        }
    } else {
        format!("{}", band.freq_hz)
    };
    let gain_text = if band.gain_db > 0 {
        format!("+{}", band.gain_db)
    } else {
        format!("{}", band.gain_db)
    };
    let col = i32::try_from(idx + 1).unwrap_or(1);

    let gain_label = TextBlock::new()
        .text(gain_text)
        .font_size(12.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .opacity(if band.gain_db == 0 { 0.55 } else { 0.95 })
        .horizontal_alignment(HorizontalAlignment::Center)
        .grid_row(0)
        .grid_column(col);

    let slider = Slider::new()
        .orientation(Orientation::Vertical)
        .min_width(24.0)
        .height(slider_height)
        .minimum(-bound_f64)
        .maximum(bound_f64)
        .step_frequency(1.0)
        .value(f64::from(band.gain_db))
        .is_enabled(enabled)
        .horizontal_alignment(HorizontalAlignment::Center)
        .grid_row(1)
        .grid_column(col)
        .on_value_changed(ctx.callback(move |v: f64| {
            #[allow(clippy::cast_possible_truncation)]
            let gain_db = v.round().clamp(-bound_f64, bound_f64) as i8;
            if gain_db == band.gain_db {
                return AppMessage::NoOp;
            }
            AppMessage::SetCustomEqBand {
                index: idx,
                gain_db,
            }
        }));

    let freq_label = TextBlock::new()
        .text(freq_text)
        .font_size(12.0)
        .opacity(0.72)
        .horizontal_alignment(HorizontalAlignment::Center)
        .grid_row(2)
        .grid_column(col);

    items.push(keyed(format!("eq-gain-{idx}"), gain_label));
    items.push(keyed(
        format!("eq-slider-{idx}-{slider_revert_gen}"),
        slider,
    ));
    items.push(keyed(format!("eq-freq-{idx}"), freq_label));
}
