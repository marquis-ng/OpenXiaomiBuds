//! In-scope RCSP command builders, response parsers, and hard write-safety allowlist.

use crate::ProtocolError;
use crate::frame::{RcspFrame, opcode};
use crate::models::{
    BatterySnapshot, CommuteMode, CustomEqState, DeviceRunInfo, EqBand, FindTarget,
    FirmwareVersion, FitQuality, FitTestEvent, GestureAction, GestureActionValue, GestureEntry,
    GestureType, NoiseCycleMask, NoiseMode, NotificationVolume, SoundScene, SpatialAudioMode,
    TargetInfo, VoiceDetectionMode, WearStatus,
};
use crate::tlv::{DeviceConfigTlv, ShortTlv};

/// Confirmed in-scope `GET/SET_DEVICE_CONFIG` (`0xF3`/`0xF2`) IDs.
pub mod config_id {
    pub const GESTURE_REMAP: u16 = 0x0002;
    pub const AUTO_ANSWER_PHONE: u16 = 0x0003;
    pub const DUAL_CONNECTION: u16 = 0x0004;
    /// `3003` Ear tip fit test start (`[0x01]`) / stop (`[0x00]`) (`CONFIG_OPEN_COMPACTNESS`).
    pub const FIT_TEST_CONTROL: u16 = 0x0005;
    /// `3003` Ear tip fit test `0xF4` notification (`CONFIG_COMPACTNESS_LISTENER`, `[left, right]`).
    pub const FIT_TEST_RESULT: u16 = 0x0006;
    pub const EQ_PRESET: u16 = 0x0007;
    /// Bluetooth device broadcast name (`own_set_device_name`, UTF-8, up to 30 bytes).
    pub const DEVICE_NAME: u16 = 0x0008;
    pub const FIND_DEVICE: u16 = 0x0009;
    pub const GESTURE_NOISE_CYCLE: u16 = 0x000A;
    pub const NOISE_LEVEL: u16 = 0x000B;
    /// Read/notify earbud wear & case status (`DeviceConfigRemindLost`).
    pub const WEAR_STATUS: u16 = 0x000C;
    /// Voice detection / conversation awareness (`CallListenerConfig`, `[isOpen, seconds]`).
    pub const VOICE_DETECTION: u16 = 0x000D;
    /// Write-only spatial audio bitfield (`SET_DEVICE_CONFIG` `0xF2`).
    pub const SPATIAL_AUDIO: u16 = 0x001D;
    /// Read/notify spatial audio bitfield (`GET_DEVICE_CONFIG` `0xF3` / `NOTIFY_DEVICE_CONFIG` `0xF4`).
    pub const SPATIAL_AUDIO_CONFIG: u16 = 0x001E;
    pub const VIRTUAL_SURROUND: u16 = 0x0024;
    pub const AUTO_NOISE: u16 = 0x0025;
    pub const SERIAL_NUMBER: u16 = 0x0027;
    /// Write-only 4-byte big-endian Unix epoch seconds (`DeviceConfigTime`).
    pub const DEVICE_TIME: u16 = 0x0028;
    pub const ADAPTIVE_SENSE: u16 = 0x0029;
    pub const LOW_LATENCY: u16 = 0x002F;
    pub const SCENE_RENDERING: u16 = 0x0036;
    pub const CUSTOM_EQ: u16 = 0x0037;
    pub const NOTIFICATION_SOUND: u16 = 0x003A;
    pub const PERSONALIZED_ANC: u16 = 0x003B;
    /// `3013` Ear-canal fit test start (`[0x01]`) / stop (`[0x00]`) (`EAR_CANAL_DETECTION`).
    pub const EAR_FIT_TEST: u16 = 0x003C;
    /// `3013` Ear-canal fit test `0xF4` notification (`EAR_CANAL_EAR_CANAL_FIT`, `[left, right]`).
    pub const EAR_CANAL_FIT_RESULT: u16 = 0x003D;
    /// Runtime flag indicating whether saved ear-canal calibration exists (`EAR_CANAL_DETECTION_EXIST`).
    pub const FIT_CAPABILITY: u16 = 0x003E;
    pub const FIRMWARE_VERSIONS: u16 = 0x0047;
    pub const ADAPTIVE_VOLUME: u16 = 0x0048;
    /// Read-only active Bluetooth codec/sample-rate info (`CONFIG_BLUETOOTH_INFO`).
    pub const BLUETOOTH_INFO: u16 = 0x004A;
    /// Enhanced sound / audibility adaptation (`AUDIBILITY_ADAPTATION`, 1B `0/1`).
    pub const ENHANCED_SOUND: u16 = 0x0059;
    pub const SMART_DENOISE: u16 = 0x0066;
    pub const COMMUTING_IMMERSE: u16 = 0x0067;
    /// Audio mode selector: `0x00` = Xiaomi dimensional audio, `0x01` = Dolby Audio.
    pub const DOLBY_AUDIO_SPATIAL_MODE: u16 = 0x0068;
    pub const DUAL_SYNC_STATUS: u16 = 0x007E;
    pub const NOTIFICATION_VOLUME: u16 = 0x00A1;
}

/// RCSP command response status byte indicating success.
pub const RCSP_STATUS_OK: u8 = 0x00;

/// Standard 10-band Custom EQ center frequencies (Hz) when firmware returns an empty curve.
pub const DEFAULT_CUSTOM_EQ_FREQS_HZ: [u16; 10] =
    [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

/// Default symmetric Custom EQ gain bound (±dB) when firmware reports `0`.
pub const DEFAULT_CUSTOM_EQ_GAIN_BOUND: u8 = 10;

/// Maximum UTF-8 byte length accepted by firmware `SET_DEVICE_CONFIG(0x0008)` (`0x1E` = 30 bytes).
pub const MAX_DEVICE_NAME_BYTES: usize = 30;

/// Vendor-data types used via `SET_TARGET_INFO` (`0x08`).
pub mod vendor_type {
    pub const NOISE_MODE: u8 = 0x04;
    /// Inverted boolean: `0x00` = enable, `0x01` = disable.
    pub const WEAR_DETECTION: u8 = 0x06;
}

mod target_info_tag {
    pub const NAME: u8 = 0x00;
    pub const VID_PID: u8 = 0x03;
    pub const BATTERY: u8 = 0x07;
    pub const COLOR_TYPE: u8 = 0x0D;
    pub const SPATIAL_TYPE: u8 = 0x0E;
    pub const VIRTUAL_SURROUND_TYPE: u8 = 0x0F;
}

mod run_info_tag {
    pub const EDR_ADDRESS: u8 = 0x00;
    pub const BLE_ADDRESS: u8 = 0x01;
    pub const ANC_STATUS: u8 = 0x09;
    pub const AUTOPLAY_STATUS: u8 = 0x0A;
}

mod status_tag {
    pub const BATTERY: u8 = 0x00;
    pub const NOISE_MODE: u8 = 0x04;
}

/// Returns `true` if `config_id` is in the verified writable allowlist.
///
/// Read-only configs (`0x1E`, `0x27`, `0x47`, `0x3E`, `0x7E`, etc.) and all out-of-scope IDs
/// (OTA, factory reset, `XiaoAi`, recording, translation, TTS, dongle, smart case) return `false`.
pub const fn is_writable_config(config_id: u16) -> bool {
    matches!(
        config_id,
        config_id::GESTURE_REMAP
            | config_id::AUTO_ANSWER_PHONE
            | config_id::DUAL_CONNECTION
            | config_id::FIT_TEST_CONTROL
            | config_id::VOICE_DETECTION
            | config_id::DEVICE_TIME
            | config_id::EQ_PRESET
            | config_id::DEVICE_NAME
            | config_id::FIND_DEVICE
            | config_id::GESTURE_NOISE_CYCLE
            | config_id::NOISE_LEVEL
            | config_id::SPATIAL_AUDIO
            | config_id::VIRTUAL_SURROUND
            | config_id::AUTO_NOISE
            | config_id::ADAPTIVE_SENSE
            | config_id::LOW_LATENCY
            | config_id::SCENE_RENDERING
            | config_id::CUSTOM_EQ
            | config_id::NOTIFICATION_SOUND
            | config_id::PERSONALIZED_ANC
            | config_id::EAR_FIT_TEST
            | config_id::ADAPTIVE_VOLUME
            | config_id::SMART_DENOISE
            | config_id::COMMUTING_IMMERSE
            | config_id::DOLBY_AUDIO_SPATIAL_MODE
            | config_id::NOTIFICATION_VOLUME
            | config_id::ENHANCED_SOUND
    )
}

/// Returns the canonical `GET_DEVICE_CONFIG` (`0xF3`) read ID corresponding to a writable config ID.
///
/// For Spatial Audio, firmware reads/notifies on `0x001E` (`SPATIAL_AUDIO_CONFIG`) while writes
/// target `0x001D` (`SPATIAL_AUDIO`). All other configs share the same ID for read and write.
pub const fn read_config_id_for(write_config_id: u16) -> u16 {
    match write_config_id {
        config_id::SPATIAL_AUDIO => config_id::SPATIAL_AUDIO_CONFIG,
        other => other,
    }
}

/// `GET_TARGET_INFO` (`0x02`) with full mask `FF FF FF FF`.
pub fn build_get_target_info(seq: u8) -> RcspFrame {
    RcspFrame::command(
        opcode::GET_TARGET_INFO,
        seq,
        &[0xFF, 0xFF, 0xFF, 0xFF],
        true,
    )
}

/// `GET_DEVICE_RUN_INFO` (`0x09`) with full mask `FF FF FF FF`.
pub fn build_get_run_info(seq: u8) -> RcspFrame {
    RcspFrame::command(
        opcode::GET_DEVICE_RUN_INFO,
        seq,
        &[0xFF, 0xFF, 0xFF, 0xFF],
        true,
    )
}

/// Maximum number of 2-byte config IDs that fit in a single `GET_DEVICE_CONFIG` frame.
const MAX_GET_CONFIG_IDS: usize = (crate::frame::MAX_PAYLOAD_LEN - 1) / 2;

/// `GET_DEVICE_CONFIG` (`0xF3`) for one or more 2-byte big-endian config IDs.
pub fn build_get_configs(seq: u8, ids: &[u16]) -> RcspFrame {
    let ids = &ids[..ids.len().min(MAX_GET_CONFIG_IDS)];
    let mut params = Vec::with_capacity(ids.len() * 2);
    for id in ids {
        params.extend_from_slice(&id.to_be_bytes());
    }
    RcspFrame::command(opcode::GET_DEVICE_CONFIG, seq, &params, true)
}

/// Guarded `SET_DEVICE_CONFIG` (`0xF2`) builder enforcing [`is_writable_config`].
pub fn build_set_config(
    seq: u8,
    config_id: u16,
    value: Vec<u8>,
) -> Result<RcspFrame, ProtocolError> {
    if !is_writable_config(config_id) {
        return Err(ProtocolError::WriteDisallowed(config_id));
    }
    let encoded = DeviceConfigTlv::new(config_id, value).encode()?;
    Ok(RcspFrame::command(
        opcode::SET_DEVICE_CONFIG,
        seq,
        &encoded,
        true,
    ))
}

/// Guarded `SET_TARGET_INFO` (`0x08`) vendor-data builder (only `0x04` and `0x06` allowed).
pub fn build_set_vendor(seq: u8, tag: u8, value: Vec<u8>) -> Result<RcspFrame, ProtocolError> {
    if tag != vendor_type::NOISE_MODE && tag != vendor_type::WEAR_DETECTION {
        return Err(ProtocolError::VendorWriteDisallowed(tag));
    }
    let encoded = ShortTlv::new(tag, value).encode()?;
    Ok(RcspFrame::command(
        opcode::SET_TARGET_INFO,
        seq,
        &encoded,
        true,
    ))
}

fn build_allowed_short_config(seq: u8, config_id: u16, value: &[u8]) -> RcspFrame {
    debug_assert!(is_writable_config(config_id));
    debug_assert!(value.len() <= 253);
    let mut encoded = Vec::with_capacity(value.len() + 3);
    encoded.push(u8::try_from(value.len() + 2).unwrap_or(u8::MAX));
    encoded.extend_from_slice(&config_id.to_be_bytes());
    encoded.extend_from_slice(value);
    RcspFrame::command(opcode::SET_DEVICE_CONFIG, seq, &encoded, true)
}

fn build_allowed_short_vendor(seq: u8, tag: u8, value: &[u8]) -> RcspFrame {
    debug_assert!(tag == vendor_type::NOISE_MODE || tag == vendor_type::WEAR_DETECTION);
    debug_assert!(value.len() <= 254);
    let mut encoded = Vec::with_capacity(value.len() + 2);
    encoded.push(u8::try_from(value.len() + 1).unwrap_or(u8::MAX));
    encoded.push(tag);
    encoded.extend_from_slice(value);
    RcspFrame::command(opcode::SET_TARGET_INFO, seq, &encoded, true)
}

/// Dedicated noise-mode switch (`0x08` vendor type `0x04`).
pub fn build_set_noise_mode(seq: u8, mode: NoiseMode) -> RcspFrame {
    build_allowed_short_vendor(seq, vendor_type::NOISE_MODE, &[mode as u8])
}

/// Dedicated wear-detection toggle (`0x08` vendor type `0x06`, inverted boolean).
pub fn build_set_wear_detection(seq: u8, enabled: bool) -> RcspFrame {
    build_allowed_short_vendor(seq, vendor_type::WEAR_DETECTION, &[u8::from(!enabled)])
}

const MAX_CUSTOM_EQ_BANDS: usize = 32;

fn encode_custom_eq_payload(prefix: &[u8], bands: &[EqBand]) -> Result<Vec<u8>, ProtocolError> {
    if bands.is_empty() || bands.len() > MAX_CUSTOM_EQ_BANDS {
        return Err(ProtocolError::InvalidValue {
            field: "custom_eq.bands",
            detail: "band count must be between 1 and 32",
        });
    }
    let mut val = Vec::with_capacity(prefix.len() + 1 + bands.len() * 3);
    val.extend_from_slice(prefix);
    val.push(u8::try_from(bands.len()).unwrap_or(32));
    for b in bands {
        val.extend_from_slice(&b.freq_hz.to_be_bytes());
        val.push(EqBand::encode_gain(b.gain_db));
    }
    Ok(val)
}

/// Encodes the raw `0x37` payload for saving a Custom EQ curve:
/// `[01][0A][01][01][01][00][count][bars...]`.
pub fn encode_set_custom_eq_value(bands: &[EqBand]) -> Result<Vec<u8>, ProtocolError> {
    encode_custom_eq_payload(&[0x01, 0x0A, 0x01, 0x01, 0x01, 0x00], bands)
}

/// Encodes config `0x37` operation 3 (`[0x01, mode]`) to select Custom/Personalized EQ mode.
#[must_use]
pub fn encode_select_custom_eq_mode(mode: u8) -> Vec<u8> {
    vec![0x01, mode]
}

/// Encodes the raw `0x37` payload for previewing a Custom EQ curve:
/// `[05][01][01][count][bars...]`.
pub fn encode_preview_custom_eq_value(bands: &[EqBand]) -> Result<Vec<u8>, ProtocolError> {
    encode_custom_eq_payload(&[0x05, 0x01, 0x01], bands)
}

/// Raw `0x37` payload for resetting Custom EQ (`[04][01][01][01]`).
pub const RESET_CUSTOM_EQ_VALUE: [u8; 4] = [0x04, 0x01, 0x01, 0x01];

/// Custom EQ save (`0xF2` config `0x37`: `[01][0A][01][01][01][00][count][bars...]`).
pub fn build_set_custom_eq(seq: u8, bands: &[EqBand]) -> Result<RcspFrame, ProtocolError> {
    build_set_config(
        seq,
        config_id::CUSTOM_EQ,
        encode_set_custom_eq_value(bands)?,
    )
}

/// Encodes the raw `0x36` Scene rendering value (`[00]` or `[01][mode]`).
pub fn encode_scene_value(scene: Option<SoundScene>) -> Vec<u8> {
    match scene {
        None => vec![0x00],
        Some(s) => vec![0x01, s as u8],
    }
}

/// Encodes `0x36` Scene rendering enable payload (`[01][mode]`, using `0xFF` when no scene is
/// selected yet to match APK `DeviceConfigSceneRendering.paramsToValue()`).
pub fn encode_scene_activate(scene: Option<SoundScene>) -> Vec<u8> {
    vec![0x01, scene.map_or(0xFF, |s| s as u8)]
}

/// Encodes the raw `0x02` gesture remap payload (`[gesture][left|0xFF][right|0xFF]`).
pub fn encode_set_gesture_value(
    gesture: GestureType,
    left: Option<u8>,
    right: Option<u8>,
) -> Result<Vec<u8>, ProtocolError> {
    if left.is_none() && right.is_none() {
        return Err(ProtocolError::InvalidValue {
            field: "gesture",
            detail: "at least one side must be specified",
        });
    }
    if left == Some(0xFF) || right == Some(0xFF) {
        return Err(ProtocolError::InvalidValue {
            field: "gesture",
            detail: "0xFF is reserved for the unchanged-side sentinel",
        });
    }
    Ok(vec![
        gesture as u8,
        left.unwrap_or(0xFF),
        right.unwrap_or(0xFF),
    ])
}

/// Gesture remapping (`0xF2` config `0x02`: `[gesture][left|0xFF][right|0xFF]`).
pub fn build_set_gesture(
    seq: u8,
    gesture: GestureType,
    left: Option<GestureAction>,
    right: Option<GestureAction>,
) -> Result<RcspFrame, ProtocolError> {
    let value = encode_set_gesture_value(gesture, left.map(|a| a as u8), right.map(|a| a as u8))?;
    build_set_config(seq, config_id::GESTURE_REMAP, value)
}

/// Encodes the raw `0x0A` long-press noise control cycle payload (`[leftMask|0xFF][rightMask|0xFF]`).
///
/// Enforces the Xiaomi Earbuds minimum-two-modes rule per modified side and rejects `[0xFF, 0xFF]`.
pub fn encode_set_gesture_noise_cycle_value(
    left: Option<NoiseCycleMask>,
    right: Option<NoiseCycleMask>,
) -> Result<Vec<u8>, ProtocolError> {
    if left.is_none() && right.is_none() {
        return Err(ProtocolError::InvalidValue {
            field: "gesture_noise_cycle",
            detail: "at least one side must be specified",
        });
    }
    for side in [left, right].into_iter().flatten() {
        if side.raw() == 0xFF {
            return Err(ProtocolError::InvalidValue {
                field: "gesture_noise_cycle",
                detail: "0xFF is reserved for the unchanged-side sentinel",
            });
        }
        if side.enabled_count() < 2 {
            return Err(ProtocolError::InvalidValue {
                field: "gesture_noise_cycle",
                detail: "at least two noise control modes must be enabled",
            });
        }
    }
    Ok(vec![
        left.map_or(0xFF, NoiseCycleMask::raw),
        right.map_or(0xFF, NoiseCycleMask::raw),
    ])
}

/// Long-press noise control cycle write (`0xF2` config `0x0A`: `[leftMask|0xFF][rightMask|0xFF]`).
pub fn build_set_gesture_noise_cycle(
    seq: u8,
    left: Option<NoiseCycleMask>,
    right: Option<NoiseCycleMask>,
) -> Result<RcspFrame, ProtocolError> {
    let value = encode_set_gesture_noise_cycle_value(left, right)?;
    build_set_config(seq, config_id::GESTURE_NOISE_CYCLE, value)
}

/// Parses config `0x02` (`GESTURE_REMAP`) packed 3-byte `[setType][leftAction][rightAction]` entries.
///
/// Preserves unknown/phone-only action bytes, treats `0xFF` as unchanged/unavailable (`None`),
/// and ignores unknown trigger types or trailing fragments.
pub fn parse_gestures(val: &[u8]) -> Vec<GestureEntry> {
    let mut entries: Vec<GestureEntry> = Vec::new();
    for chunk in val.as_chunks::<3>().0 {
        let Some(gesture) = GestureType::from_u8(chunk[0]) else {
            continue;
        };
        let decode_side = |b: u8| (b != 0xFF).then(|| GestureActionValue::from_u8(b));
        let entry = GestureEntry {
            gesture,
            left: decode_side(chunk[1]),
            right: decode_side(chunk[2]),
        };
        if let Some(existing) = entries.iter_mut().find(|e| e.gesture == gesture) {
            existing.merge_from(entry);
        } else {
            entries.push(entry);
        }
    }
    entries
}

/// Parses config `0x0A` (`GESTURE_NOISE_CYCLE`) 2-byte `[leftMask][rightMask]` bitmasks.
///
/// Maps `0xFF` (unchanged/unavailable sentinel) and `0x00` (no modes enabled / unsupported dummy)
/// to `None` per side.
pub fn parse_gesture_noise_cycle(
    val: &[u8],
) -> Option<(Option<NoiseCycleMask>, Option<NoiseCycleMask>)> {
    if val.len() < 2 {
        return None;
    }
    let decode_side = |b: u8| {
        let mask = NoiseCycleMask::from_raw(b);
        if b == 0xFF || mask.enabled_count() == 0 {
            None
        } else {
            Some(mask)
        }
    };
    Some((decode_side(val[0]), decode_side(val[1])))
}

/// Find device start/stop (`0xF2` config `0x09`: `[state][deviceType]`).
pub fn build_set_find_device(seq: u8, ringing: bool, target: FindTarget) -> RcspFrame {
    build_allowed_short_config(
        seq,
        config_id::FIND_DEVICE,
        &[u8::from(ringing), target as u8],
    )
}

/// Parses `GET_TARGET_INFO` (`0x02`) response parameters into [`TargetInfo`].
pub fn parse_target_info(params: &[u8]) -> Result<TargetInfo, ProtocolError> {
    let mut info = TargetInfo::default();
    for tlv in ShortTlv::decode_all(params)? {
        match tlv.tag {
            target_info_tag::NAME => {
                let bytes = match tlv.value.iter().position(|&b| b == 0) {
                    Some(nul) => &tlv.value[..nul],
                    None => &tlv.value,
                };
                info.name = Some(String::from_utf8_lossy(bytes).into_owned());
            }
            target_info_tag::VID_PID if tlv.value.len() >= 4 => {
                info.vid = Some(u16::from_be_bytes([tlv.value[0], tlv.value[1]]));
                info.pid = Some(u16::from_be_bytes([tlv.value[2], tlv.value[3]]));
            }
            target_info_tag::BATTERY if !tlv.value.is_empty() => {
                info.battery = Some(BatterySnapshot::from_rcsp_array(&tlv.value));
            }
            target_info_tag::COLOR_TYPE if tlv.value.len() == 1 => {
                info.color_type = Some(tlv.value[0]);
            }
            target_info_tag::SPATIAL_TYPE if !tlv.value.is_empty() => {
                info.spatial_type = Some(tlv.value[0]);
            }
            target_info_tag::VIRTUAL_SURROUND_TYPE if !tlv.value.is_empty() => {
                info.virtual_surround_type = Some(tlv.value[0]);
            }
            _ => {}
        }
    }
    Ok(info)
}

/// Parses `GET_DEVICE_RUN_INFO` (`0x09`) response parameters into [`DeviceRunInfo`].
pub fn parse_run_info(params: &[u8]) -> Result<DeviceRunInfo, ProtocolError> {
    let mut info = DeviceRunInfo::default();
    for tlv in ShortTlv::decode_all(params)? {
        match tlv.tag {
            run_info_tag::EDR_ADDRESS if tlv.value.len() >= 6 => {
                let mut mac = [0u8; 6];
                mac.copy_from_slice(&tlv.value[..6]);
                info.edr_address = Some(mac);
            }
            run_info_tag::BLE_ADDRESS if tlv.value.len() >= 6 => {
                let mut mac = [0u8; 6];
                mac.copy_from_slice(&tlv.value[..6]);
                info.ble_address = Some(mac);
            }
            run_info_tag::ANC_STATUS if !tlv.value.is_empty() => {
                info.anc_status = Some(tlv.value[0]);
            }
            run_info_tag::AUTOPLAY_STATUS if !tlv.value.is_empty() => {
                info.autoplay_status = Some(tlv.value[0]);
            }
            _ => {}
        }
    }
    Ok(info)
}

/// Parsed fields from unsolicited `REPORT_DEVICE_STATUS` (`0x0E`) notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceStatusReport {
    pub battery: Option<BatterySnapshot>,
    pub noise_mode: Option<NoiseMode>,
}

/// Parses `REPORT_DEVICE_STATUS` (`0x0E`) battery (`0x00`) and ANC status (`0x04`) events.
pub fn parse_status_report(params: &[u8]) -> Result<DeviceStatusReport, ProtocolError> {
    let mut report = DeviceStatusReport::default();
    for tlv in ShortTlv::decode_all(params)? {
        match tlv.tag {
            status_tag::BATTERY if !tlv.value.is_empty() => {
                report.battery = Some(BatterySnapshot::from_rcsp_array(&tlv.value));
            }
            status_tag::NOISE_MODE => {
                if let Some(&mode_byte) = tlv.value.first() {
                    report.noise_mode = NoiseMode::from_u8(mode_byte);
                }
            }
            _ => {}
        }
    }
    Ok(report)
}

/// Parses `REPORT_DEVICE_STATUS` (`0x0E`) battery event (`type 0x00`) if present.
pub fn parse_status_battery(params: &[u8]) -> Result<Option<BatterySnapshot>, ProtocolError> {
    Ok(parse_status_report(params)?.battery)
}

/// Parses config `0x08` (`DEVICE_NAME`) into a trimmed non-empty UTF-8 device name.
pub fn parse_device_name(val: &[u8]) -> Option<String> {
    let trimmed_bytes = match val.iter().position(|&b| b == 0) {
        Some(nul) => &val[..nul],
        None => val,
    };
    let text = String::from_utf8_lossy(trimmed_bytes);
    let clean = text.trim();
    (!clean.is_empty()).then(|| clean.to_string())
}

/// Validates and encodes a Bluetooth device name for `SET_DEVICE_CONFIG(0x0008)`.
pub fn encode_device_name(name: &str) -> Result<Vec<u8>, ProtocolError> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err(ProtocolError::InvalidValue {
            field: "device_name",
            detail: "name cannot be empty",
        });
    }
    if clean.contains('\0') {
        return Err(ProtocolError::InvalidValue {
            field: "device_name",
            detail: "name cannot contain NUL bytes",
        });
    }
    if clean.len() > MAX_DEVICE_NAME_BYTES {
        return Err(ProtocolError::InvalidValue {
            field: "device_name",
            detail: "name exceeds 30 UTF-8 bytes",
        });
    }
    Ok(clean.as_bytes().to_vec())
}

/// Parses config `0x47` (4-byte left/right nibble firmware versions).
pub fn parse_firmware_versions(val: &[u8]) -> Option<(FirmwareVersion, FirmwareVersion)> {
    if val.len() < 4 {
        return None;
    }
    Some((
        FirmwareVersion::from_nibbles([val[0], val[1]]),
        FirmwareVersion::from_nibbles([val[2], val[3]]),
    ))
}

/// Parses config `0x27` (`SERIAL_NUMBER` / `DeviceConfigSN`) into a trimmed printable string.
///
/// Firmware returns the serial number as raw ASCII/UTF-8 bytes (occasionally NUL-padded).
pub fn parse_serial_number(val: &[u8]) -> Option<String> {
    let stripped: Vec<u8> = val.iter().copied().filter(|&b| b != 0).collect();
    let text = String::from_utf8_lossy(&stripped);
    let clean = text.trim();
    if clean.is_empty() || !clean.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return None;
    }
    Some(clean.to_string())
}

/// Parses `0xF4` fit test notifications on `0x0006` (`3003`) or `0x003D` (`3013`).
///
/// Protocol codes:
/// - `9` on either side -> not worn in both ears
/// - `10` on either side -> active call blocks test
/// - `3` on either side -> firmware ready; host begins playing the acoustic cue
/// - Both sides in `{1, 2, 4}` -> test complete (`1` = Good, `2`/`4` = Adjust)
pub fn parse_fit_test_notify(val: &[u8]) -> Option<FitTestEvent> {
    let left = *val.first()?;
    let right_opt = val.get(1).copied();

    if left == 9 || right_opt == Some(9) {
        return Some(FitTestEvent::NotInEars);
    }
    if left == 10 || right_opt == Some(10) {
        return Some(FitTestEvent::InCall);
    }
    if left == 3 || right_opt == Some(3) {
        return Some(FitTestEvent::ReadyStartAudio);
    }

    let Some(right) = right_opt else {
        return Some(FitTestEvent::Pending);
    };

    let lq = FitQuality::from_u8(left);
    let rq = FitQuality::from_u8(right);
    if lq != FitQuality::Unknown && rq != FitQuality::Unknown {
        Some(FitTestEvent::Result {
            left: lq,
            right: rq,
        })
    } else {
        Some(FitTestEvent::Pending)
    }
}

/// Parses config `0x37` custom EQ response:
/// `[01][mode][maxBound][minBound][eqId][nameLen][name...][barCount][bars...]`.
pub fn parse_custom_eq(val: &[u8]) -> Option<CustomEqState> {
    if val.len() < 7 || val[0] != 0x01 {
        return None;
    }
    let mode = val[1];
    if val[2] > 127 {
        return None;
    }
    let gain_bound = if val[2] == 0 {
        DEFAULT_CUSTOM_EQ_GAIN_BOUND
    } else {
        val[2]
    };
    // val[3] is `minBound` (encoded negative bound; symmetrical with `gain_bound`).
    let eq_id = val[4];
    let name_len = usize::from(val[5]);
    let bar_count_idx = 6 + name_len;
    if bar_count_idx >= val.len() {
        return None;
    }
    let name = String::from_utf8_lossy(&val[6..bar_count_idx]).into_owned();
    let bar_count = usize::from(val[bar_count_idx]);
    let bars_start = bar_count_idx + 1;
    if bar_count == 0 || bar_count > MAX_CUSTOM_EQ_BANDS || bars_start + bar_count * 3 > val.len() {
        return None;
    }
    let mut bands = Vec::with_capacity(bar_count);
    for i in 0..bar_count {
        let off = bars_start + i * 3;
        bands.push(EqBand {
            freq_hz: u16::from_be_bytes([val[off], val[off + 1]]),
            gain_db: EqBand::decode_gain(val[off + 2]),
        });
    }
    Some(CustomEqState {
        mode,
        gain_bound,
        eq_id,
        name,
        bands,
    })
}

/// Parses config `0x0B` (`[mode]` or `[mode][level]`) into `(NoiseMode, Option<u8>)`.
pub fn parse_noise_level(val: &[u8]) -> Option<(NoiseMode, Option<u8>)> {
    let mode = NoiseMode::from_u8(*val.first()?)?;
    Some((mode, val.get(1).copied()))
}

/// Decodes `0x000C` (`WEAR_STATUS`) payload byte 0.
pub fn parse_wear_status(value: &[u8]) -> Option<WearStatus> {
    value.first().copied().map(WearStatus::from_byte)
}

/// Decodes `0x004A` (`BLUETOOTH_INFO`) to detect active 96 kHz aptX Adaptive / LDAC spatial block:
/// `value[2] == 7` and `value[9]` has both bits 7 (`0x80`) and 5 (`0x20`) set.
pub fn parse_bluetooth_info_96k_blocked(value: &[u8]) -> bool {
    value.len() > 9 && value[2] == 7 && (value[9] & 0xA0) == 0xA0
}

/// Decodes `0x0068` (`DOLBY_AUDIO_SPATIAL_MODE`) payload byte 0.
pub fn parse_spatial_audio_mode(value: &[u8]) -> Option<SpatialAudioMode> {
    value.first().copied().and_then(SpatialAudioMode::from_u8)
}

/// Decodes `0x00A1` (`NOTIFICATION_VOLUME` / `DeviceConfigNotificationVolume`).
///
/// Full `0xF3` response has 4 bytes `[current, recommended, max, min]`; `0xF4` notifies have 1 byte `[current]`.
pub fn parse_notification_volume(
    value: &[u8],
    prev: Option<NotificationVolume>,
) -> Option<NotificationVolume> {
    let current = *value.first()?;
    if value.len() >= 4 {
        let recommended = value[1];
        let max = value[2].max(1);
        let min = value[3].min(max);
        Some(NotificationVolume {
            current: current.clamp(min, max),
            recommended: recommended.clamp(min, max),
            max,
            min,
        })
    } else {
        let base = prev.unwrap_or_default();
        let max = base.max.max(1);
        let min = base.min.min(max);
        Some(NotificationVolume {
            current: current.clamp(min, max),
            recommended: base.recommended.clamp(min, max),
            max,
            min,
        })
    }
}

/// Decodes `0x000D` (`VOICE_DETECTION` / `CallListenerConfig`): `[is_open, resume_seconds]` (`len >= 2`).
pub fn parse_voice_detection(value: &[u8]) -> Option<VoiceDetectionMode> {
    if value.len() < 2 {
        return None;
    }
    match value[0] {
        0 => Some(VoiceDetectionMode::Off),
        1 => VoiceDetectionMode::from_wire(true, value[1]),
        _ => None,
    }
}

/// Encodes `0x0028` (`DEVICE_TIME` / `DeviceConfigTime`): 4-byte big-endian Unix timestamp.
pub fn encode_device_time(unix_secs: u32) -> Vec<u8> {
    unix_secs.to_be_bytes().to_vec()
}

/// Decodes `0x0067` (`COMMUTING_IMMERSE`) status byte plus optional byte-1 `cause` code.
pub fn parse_commute_mode_with_cause(value: &[u8]) -> Option<(CommuteMode, Option<u8>)> {
    let mode = value.first().copied().and_then(CommuteMode::from_u8)?;
    let cause = value.get(1).copied();
    Some((mode, cause))
}

/// Parses config `0x36` (`[00]` or `[01][mode]`) into `Option<SoundScene>`.
pub fn parse_scene_value(val: &[u8]) -> Option<Option<SoundScene>> {
    match *val.first()? {
        0 => Some(None),
        1 => {
            let mode = SoundScene::from_u8(*val.get(1)?)?;
            Some(Some(mode))
        }
        _ => None,
    }
}

/// Parses config `0x09` (`[ringing][target?]`) into active [`FindTarget`] if ringing.
pub fn parse_find_device(val: &[u8]) -> Option<Option<FindTarget>> {
    match *val.first()? {
        0 => Some(None),
        1 => {
            let target = val
                .get(1)
                .and_then(|&t| FindTarget::from_u8(t))
                .unwrap_or(FindTarget::Both);
            Some(Some(target))
        }
        _ => None,
    }
}

/// Parses config `0x7E` dual-sync status `[subCmd][subValue]` wear-detection bit.
/// Only `subCmd == 0x00` is wear-monitor state (`subValue == 0x00` = enabled, inverted);
/// other sub-commands (e.g., `0x01` hotword) return `None`.
pub fn parse_dual_sync_wear(val: &[u8]) -> Option<bool> {
    if val.len() >= 2 && val[0] == 0x00 {
        Some(val[1] == 0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SpatialConfig;

    #[test]
    fn blocks_out_of_scope_and_read_only_writes() {
        assert_eq!(
            build_set_config(0, config_id::FIRMWARE_VERSIONS, vec![0x32, 0x26]),
            Err(ProtocolError::WriteDisallowed(0x0047))
        );
        assert_eq!(
            build_set_config(0, config_id::SPATIAL_AUDIO_CONFIG, vec![0x01]),
            Err(ProtocolError::WriteDisallowed(0x001E))
        );
        assert_eq!(
            build_set_config(0, 0x007A, vec![0x01]),
            Err(ProtocolError::WriteDisallowed(0x007A))
        );
        assert_eq!(
            build_set_vendor(0, 0x05, vec![0x01]),
            Err(ProtocolError::VendorWriteDisallowed(0x05))
        );
    }

    #[test]
    fn maps_spatial_write_id_to_read_id() {
        assert_eq!(
            read_config_id_for(config_id::SPATIAL_AUDIO),
            config_id::SPATIAL_AUDIO_CONFIG
        );
        assert_eq!(
            read_config_id_for(config_id::EQ_PRESET),
            config_id::EQ_PRESET
        );
    }

    #[test]
    fn parses_status_report_battery_and_anc() {
        // Tag 0x00 (battery [90%, 85%, 100%]) + Tag 0x04 (ANC mode = 0x01)
        let params = [0x04, 0x00, 90, 85, 100, 0x02, 0x04, 0x01];
        let report = parse_status_report(&params).unwrap();
        assert_eq!(report.noise_mode, Some(NoiseMode::Anc));
        assert_eq!(report.battery.unwrap().left.percent, Some(90));
    }

    #[test]
    fn parses_custom_eq_response_with_min_bound() {
        // [subCmd=01][mode=0A][maxBound=0A][minBound=8A][eqId=01][nameLen=00][barCount=02]
        // + [100 Hz, +3 dB] + [1000 Hz, -2 dB]
        let payload = [
            0x01, 0x0A, 0x0A, 0x8A, 0x01, 0x00, 0x02, 0x00, 0x64, 0x03, 0x03, 0xE8, 0x82,
        ];
        let parsed = parse_custom_eq(&payload).expect("custom EQ should parse");
        assert_eq!(parsed.mode, 0x0A);
        assert_eq!(parsed.gain_bound, 10);
        assert_eq!(parsed.eq_id, 1);
        assert_eq!(parsed.bands.len(), 2);
        assert_eq!(
            parsed.bands[0],
            EqBand {
                freq_hz: 100,
                gain_db: 3
            }
        );
        assert_eq!(
            parsed.bands[1],
            EqBand {
                freq_hz: 1000,
                gain_db: -2
            }
        );
    }

    #[test]
    fn encodes_custom_eq_command() {
        let bands = [
            EqBand {
                freq_hz: 100,
                gain_db: 3,
            },
            EqBand {
                freq_hz: 1000,
                gain_db: -2,
            },
        ];
        let frame = build_set_custom_eq(0x00, &bands).unwrap();
        assert_eq!(
            frame.command_params(),
            &[
                0x0F, 0x00, 0x37, 0x01, 0x0A, 0x01, 0x01, 0x01, 0x00, 0x02, 0x00, 0x64, 0x03, 0x03,
                0xE8, 0x82
            ]
        );
    }

    #[test]
    fn decodes_firmware_version_3_2_2_6() {
        let (l, r) = parse_firmware_versions(&[0x32, 0x26, 0x32, 0x26]).unwrap();
        assert_eq!(l.to_string(), "3.2.2.6");
        assert_eq!(r.to_string(), "3.2.2.6");
    }

    #[test]
    fn spatial_read_modify_write_preserves_head_tracking_bit() {
        // Suppose bit 3 (head tracking) was already set on the earbuds (0x09 = spatial + head tracking).
        let current = SpatialConfig::from_raw(0x09);
        let updated = current.with_virtual_surround(true);
        assert_eq!(updated.raw, 0x19);
    }

    #[test]
    fn parses_dual_sync_wear_subcmd_and_ignores_hotword() {
        assert_eq!(parse_dual_sync_wear(&[0x00, 0x00]), Some(true));
        assert_eq!(parse_dual_sync_wear(&[0x00, 0x01]), Some(false));
        assert_eq!(parse_dual_sync_wear(&[0x01, 0x00]), None);
        assert_eq!(parse_dual_sync_wear(&[0x00]), None);
    }

    #[test]
    fn encodes_scene_activate_with_ff_sentinel() {
        assert_eq!(encode_scene_activate(None), vec![0x01, 0xFF]);
        assert_eq!(
            encode_scene_activate(Some(SoundScene::Music)),
            vec![0x01, 0x02]
        );
    }

    #[test]
    fn parses_scene_and_find_device_strictly() {
        assert_eq!(parse_scene_value(&[0x00]), Some(None));
        assert_eq!(
            parse_scene_value(&[0x01, 0x01]),
            Some(Some(SoundScene::Standard))
        );
        assert_eq!(parse_scene_value(&[0x01]), None);
        assert_eq!(parse_scene_value(&[0x01, 0xFE]), None);

        assert_eq!(parse_find_device(&[0x00]), Some(None));
        assert_eq!(
            parse_find_device(&[0x01, 0x01]),
            Some(Some(FindTarget::Left))
        );
        assert_eq!(parse_find_device(&[0x04]), None);
    }

    #[test]
    fn parses_and_encodes_gestures_preserving_unknown_actions_and_ff_sentinels() {
        // Double-tap (L: Play/Pause, R: Next), then duplicate Double-tap with L=0xFF R=VolUp
        // (must preserve L=Play/Pause), Long-press (L: Voice assistant 0x00, R: Noise control 0x06),
        // unknown trigger 0x99 skipped, trailing 1 byte ignored.
        let raw = [
            0x01, 0x01, 0x03, 0x01, 0xFF, 0x04, 0x03, 0x00, 0x06, 0x99, 0x01, 0x02, 0xAB,
        ];
        let entries = parse_gestures(&raw);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].gesture, GestureType::DoubleTap);
        assert_eq!(
            entries[0].left,
            Some(GestureActionValue::Known(GestureAction::PlayPause))
        );
        assert_eq!(
            entries[0].right,
            Some(GestureActionValue::Known(GestureAction::VolumeUp))
        );
        assert_eq!(entries[1].gesture, GestureType::LongPress);
        assert_eq!(
            entries[1].left,
            Some(GestureActionValue::Known(GestureAction::VoiceAssistant))
        );
        assert_eq!(
            entries[1].right,
            Some(GestureActionValue::Known(GestureAction::NoiseControlCycle))
        );

        let frame = build_set_gesture(
            0x05,
            GestureType::DoubleTap,
            None,
            Some(GestureAction::VolumeUp),
        )
        .expect("single-side gesture update should succeed");
        assert_eq!(
            frame.command_params(),
            &[0x05, 0x00, 0x02, 0x01, 0xFF, 0x04]
        );
        assert!(encode_set_gesture_value(GestureType::SingleTap, None, None).is_err());
        assert!(encode_set_gesture_value(GestureType::SingleTap, Some(0xFF), None).is_err());
    }

    #[test]
    fn parses_and_validates_gesture_noise_cycle_masks() {
        let (left, right) = parse_gesture_noise_cycle(&[0x06, 0x07]).unwrap();
        let left = left.unwrap();
        let right = right.unwrap();
        assert!(!left.off() && left.anc() && left.transparency());
        assert!(right.off() && right.anc() && right.transparency());
        assert!(parse_gesture_noise_cycle(&[0x07]).is_none());

        // 0xFF sentinel and 0x00 dummy must decode to None without clobbering.
        assert_eq!(
            parse_gesture_noise_cycle(&[0xFF, 0x05]),
            Some((None, Some(NoiseCycleMask::from_raw(0x05))))
        );
        assert_eq!(parse_gesture_noise_cycle(&[0x00, 0x00]), Some((None, None)));

        let frame = build_set_gesture_noise_cycle(0x09, Some(NoiseCycleMask::from_raw(0x05)), None)
            .expect("valid 2-mode left mask should encode");
        assert_eq!(frame.command_params(), &[0x04, 0x00, 0x0A, 0x05, 0xFF]);

        // Must reject <2 modes, [FF, FF], and 0xFF mask value.
        assert!(
            encode_set_gesture_noise_cycle_value(Some(NoiseCycleMask::from_raw(0x02)), None)
                .is_err()
        );
        assert!(encode_set_gesture_noise_cycle_value(None, None).is_err());
        assert!(
            encode_set_gesture_noise_cycle_value(Some(NoiseCycleMask::from_raw(0xFF)), None)
                .is_err()
        );
    }

    #[test]
    fn parse_serial_number_decodes_ascii_and_strips_nul() {
        assert_eq!(
            parse_serial_number(b"12345/AB67890\0\0"),
            Some("12345/AB67890".to_string())
        );
        assert_eq!(
            parse_serial_number(b"  SN98765  "),
            Some("SN98765".to_string())
        );
        assert_eq!(parse_serial_number(b""), None);
        assert_eq!(parse_serial_number(b"\0\0"), None);
        assert_eq!(parse_serial_number(&[0xFF, 0xFE]), None);
    }

    #[test]
    fn long_press_includes_voice_assistant() {
        assert_eq!(
            GestureAction::from_u8(0x00),
            Some(GestureAction::VoiceAssistant)
        );
        assert_eq!(GestureAction::VoiceAssistant.label(), "Voice assistant");
        assert!(
            GestureType::LongPress
                .allowed_actions()
                .contains(&GestureAction::VoiceAssistant)
        );
    }
    #[test]
    fn parses_fit_test_notify_events() {
        assert!(is_writable_config(config_id::FIT_TEST_CONTROL));
        assert!(is_writable_config(config_id::EAR_FIT_TEST));
        assert!(!is_writable_config(config_id::FIT_TEST_RESULT));
        assert!(!is_writable_config(config_id::EAR_CANAL_FIT_RESULT));
        assert!(!is_writable_config(config_id::FIT_CAPABILITY));

        assert_eq!(
            parse_fit_test_notify(&[3, 3]),
            Some(FitTestEvent::ReadyStartAudio)
        );
        assert_eq!(
            parse_fit_test_notify(&[3]),
            Some(FitTestEvent::ReadyStartAudio)
        );
        assert_eq!(
            parse_fit_test_notify(&[9, 0]),
            Some(FitTestEvent::NotInEars)
        );
        assert_eq!(parse_fit_test_notify(&[0, 10]), Some(FitTestEvent::InCall));
        assert_eq!(
            parse_fit_test_notify(&[1, 2]),
            Some(FitTestEvent::Result {
                left: FitQuality::Good,
                right: FitQuality::Adjust,
            })
        );
        assert_eq!(
            parse_fit_test_notify(&[4, 1]),
            Some(FitTestEvent::Result {
                left: FitQuality::Adjust,
                right: FitQuality::Good,
            })
        );
        assert_eq!(parse_fit_test_notify(&[0, 0]), Some(FitTestEvent::Pending));
        assert_eq!(parse_fit_test_notify(&[]), None);
    }

    #[test]
    fn parse_fit_test_notify_requires_two_bytes_for_result_but_allows_one_byte_controls() {
        assert_eq!(parse_fit_test_notify(&[1]), Some(FitTestEvent::Pending));
        assert_eq!(
            parse_fit_test_notify(&[3]),
            Some(FitTestEvent::ReadyStartAudio)
        );
        assert_eq!(parse_fit_test_notify(&[9]), Some(FitTestEvent::NotInEars));
        assert_eq!(parse_fit_test_notify(&[10]), Some(FitTestEvent::InCall));
        assert_eq!(
            parse_fit_test_notify(&[1, 2]),
            Some(FitTestEvent::Result {
                left: FitQuality::Good,
                right: FitQuality::Adjust,
            })
        );
    }

    #[test]
    fn parse_status_report_treats_tag_0x04_strictly_as_anc_status() {
        let r1 = parse_status_report(&[0x02, 0x04, 0x01]).unwrap();
        assert_eq!(r1.noise_mode, Some(NoiseMode::Anc));
        assert_eq!(r1.battery, None);

        let r2 = parse_status_report(&[0x04, 0x04, 0x02, 90, 50]).unwrap();
        assert_eq!(r2.noise_mode, Some(NoiseMode::Transparency));
        assert_eq!(r2.battery, None);
    }

    #[test]
    fn custom_eq_reset_payload_and_noise_level_length() {
        assert_eq!(RESET_CUSTOM_EQ_VALUE, [0x04, 0x01, 0x01, 0x01]);
        assert_eq!(parse_noise_level(&[]), None);
        assert_eq!(parse_noise_level(&[0x00]), Some((NoiseMode::Off, None)));
        assert_eq!(
            parse_noise_level(&[0x01, 0x02]),
            Some((NoiseMode::Anc, Some(2)))
        );
        assert_eq!(parse_voice_detection(&[0x00]), None);
        assert_eq!(
            parse_voice_detection(&[0x00, 0x00]),
            Some(VoiceDetectionMode::Off)
        );
        assert_eq!(parse_voice_detection(&[0x01]), None);
        assert_eq!(
            parse_voice_detection(&[0x01, 10]),
            VoiceDetectionMode::from_wire(true, 10)
        );
    }

    #[test]
    fn parse_serial_number_strips_leading_and_trailing_nul() {
        let raw = b"\0\x0012345/67890\0";
        assert_eq!(parse_serial_number(raw).as_deref(), Some("12345/67890"));
    }

    #[test]
    fn parse_custom_eq_accepts_nonzero_profile_id() {
        // sub=0x01, mode=0x0A, max_bound=10, min_bound=0xF6 (-10), eq_id=2, name_len=0, band_count=1, freq=32Hz, gain=0
        let raw = [0x01, 0x0A, 10, 0xF6, 0x02, 0x00, 0x01, 0x00, 0x20, 0x00];
        let parsed = parse_custom_eq(&raw).expect("eq_id=2 should parse");
        assert_eq!(parsed.eq_id, 2);
        assert_eq!(parsed.bands.len(), 1);
    }

    #[test]
    fn parse_and_encode_device_name_enforces_utf8_limit() {
        assert_eq!(
            parse_device_name(b"bee bee boo boo\0\0").as_deref(),
            Some("bee bee boo boo")
        );
        assert_eq!(parse_device_name(b"   \0"), None);
        assert_eq!(
            encode_device_name("  My Buds  ").unwrap(),
            b"My Buds".to_vec()
        );
        assert!(encode_device_name("   ").is_err());
        assert!(encode_device_name(&"a".repeat(MAX_DEVICE_NAME_BYTES)).is_ok());
        assert!(encode_device_name(&"a".repeat(MAX_DEVICE_NAME_BYTES + 1)).is_err());
    }

    #[test]
    fn enhanced_sound_is_writable_and_notification_volume_normalizes_inverted_prev() {
        assert!(is_writable_config(config_id::ENHANCED_SOUND));
        let bad_prev = NotificationVolume {
            current: 5,
            recommended: 10,
            max: 0,
            min: 8,
        };
        let parsed = parse_notification_volume(&[3], Some(bad_prev)).unwrap();
        assert_eq!(parsed.max, 1);
        assert_eq!(parsed.min, 1);
        assert_eq!(parsed.current, 1);
        assert_eq!(parsed.recommended, 1);
    }

    #[test]
    fn encode_device_name_rejects_embedded_nul() {
        assert!(encode_device_name("Buds\0Pro").is_err());
    }

    #[test]
    fn parse_target_info_and_run_info_and_empty_battery_tlv() {
        // Regression for B30 + previously untested parse_target_info / parse_run_info
        let mut target_wire = Vec::new();
        target_wire.extend(
            ShortTlv::new(target_info_tag::NAME, b"My Buds\0\0".to_vec())
                .encode()
                .unwrap(),
        );
        target_wire.extend(
            ShortTlv::new(target_info_tag::VID_PID, vec![0x27, 0x17, 0x50, 0xE3])
                .encode()
                .unwrap(),
        );
        target_wire.extend(
            ShortTlv::new(target_info_tag::BATTERY, vec![])
                .encode()
                .unwrap(),
        );
        target_wire.extend(
            ShortTlv::new(target_info_tag::COLOR_TYPE, vec![0x02])
                .encode()
                .unwrap(),
        );
        target_wire.extend(
            ShortTlv::new(target_info_tag::SPATIAL_TYPE, vec![0x01])
                .encode()
                .unwrap(),
        );
        let ti = parse_target_info(&target_wire).unwrap();
        assert_eq!(ti.name.as_deref(), Some("My Buds"));
        assert_eq!(ti.vid, Some(0x2717));
        assert_eq!(ti.pid, Some(0x50E3));
        assert_eq!(ti.battery, None);
        assert_eq!(ti.color_type, Some(0x02));
        assert_eq!(ti.spatial_type, Some(0x01));

        // Empty battery TLV in status report must yield None.
        let status_wire = ShortTlv::new(status_tag::BATTERY, vec![]).encode().unwrap();
        assert_eq!(parse_status_report(&status_wire).unwrap().battery, None);

        // parse_run_info
        let mut run_wire = Vec::new();
        run_wire.extend(
            ShortTlv::new(run_info_tag::EDR_ADDRESS, vec![1, 2, 3, 4, 5, 6])
                .encode()
                .unwrap(),
        );
        run_wire.extend(
            ShortTlv::new(run_info_tag::ANC_STATUS, vec![0x01])
                .encode()
                .unwrap(),
        );
        run_wire.extend(
            ShortTlv::new(run_info_tag::AUTOPLAY_STATUS, vec![0x00])
                .encode()
                .unwrap(),
        );
        let ri = parse_run_info(&run_wire).unwrap();
        assert_eq!(ri.edr_address, Some([1, 2, 3, 4, 5, 6]));
        assert_eq!(ri.anc_status, Some(0x01));
        assert_eq!(ri.autoplay_status, Some(0x00));
    }

    #[test]
    fn parse_custom_eq_boundary_and_error_cases() {
        assert!(parse_custom_eq(&[0x01; 6]).is_none());
        assert!(parse_custom_eq(&[0x02, 0x0A, 10, 0xF6, 1, 0, 1, 0, 32, 0]).is_none());
        // bar_count == 0 -> None
        assert!(parse_custom_eq(&[0x01, 0x0A, 10, 0xF6, 1, 0, 0]).is_none());
        // bar_count > 32 -> None
        assert!(parse_custom_eq(&[0x01, 0x0A, 10, 0xF6, 1, 0, 33]).is_none());
        // Truncated bar -> None
        assert!(parse_custom_eq(&[0x01, 0x0A, 10, 0xF6, 1, 0, 1, 0, 32]).is_none());
        // 4-byte full notification volume response
        let nv = parse_notification_volume(&[6, 5, 10, 1], None).unwrap();
        assert_eq!(nv.current, 6);
        assert_eq!(nv.recommended, 5);
        assert_eq!(nv.max, 10);
        assert_eq!(nv.min, 1);
    }
}
