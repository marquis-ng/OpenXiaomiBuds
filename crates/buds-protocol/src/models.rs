//! Domain models for `buds-protocol`.

use serde::{Deserialize, Serialize};

/// Single-component battery state decoded from RCSP (`0x02` attr `0x07` or `0x0E` event `0x00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BatteryCell {
    /// Percentage `0..=100`, or `None` when absent/unknown (`0xFF` or `> 100`).
    pub percent: Option<u8>,
    /// Charging bit (RCSP/`0xFF`: `Some(bool)`; `0xFD2D`: `Some(true)` when bit 7 is set, else `None`).
    pub charging: Option<bool>,
}

impl BatteryCell {
    /// Decodes an authenticated RCSP battery byte (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown).
    pub fn from_rcsp_byte(byte: u8) -> Self {
        if byte == 0xFF {
            return Self::default();
        }
        let charging = (byte & 0x80) != 0;
        let pct = byte & 0x7F;
        if pct <= 100 {
            Self {
                percent: Some(pct),
                charging: Some(charging),
            }
        } else {
            Self::default()
        }
    }

    /// Decodes a passive `0xFD2D` BLE advertisement battery byte.
    /// When bit 7 (`0x80`) is set and bits `0..=6` are `<= 100`, reports `charging: Some(true)`
    /// so low-battery notifications do not fire for charging buds/cases; otherwise `charging` is `None`.
    pub fn from_advert_byte(byte: u8) -> Self {
        if byte <= 100 {
            Self {
                percent: Some(byte),
                charging: None,
            }
        } else if (byte & 0x80) != 0 && (byte & 0x7F) <= 100 {
            Self {
                percent: Some(byte & 0x7F),
                charging: Some(true),
            }
        } else {
            Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BatterySnapshot {
    pub left: BatteryCell,
    pub right: BatteryCell,
    pub case: BatteryCell,
}

impl BatterySnapshot {
    /// Decodes RCSP 2-byte (`[L, R]`) or 3-byte (`[L, R, Case]`) battery array.
    pub fn from_rcsp_array(bytes: &[u8]) -> Self {
        Self {
            left: bytes
                .first()
                .copied()
                .map(BatteryCell::from_rcsp_byte)
                .unwrap_or_default(),
            right: bytes
                .get(1)
                .copied()
                .map(BatteryCell::from_rcsp_byte)
                .unwrap_or_default(),
            case: bytes
                .get(2)
                .copied()
                .map(BatteryCell::from_rcsp_byte)
                .unwrap_or_default(),
        }
    }
}

/// Earbud wear & case status decoded from config `0x000C` (`DeviceConfigRemindLost`).
///
/// Bit layout (byte 0): bit 3 = left worn, bit 2 = right worn, bit 1 = left in case, bit 0 = right in case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct WearStatus {
    pub left_worn: bool,
    pub right_worn: bool,
    pub left_in_case: bool,
    pub right_in_case: bool,
}

impl WearStatus {
    pub const fn from_byte(b: u8) -> Self {
        Self {
            left_worn: (b & 0x08) != 0,
            right_worn: (b & 0x04) != 0,
            left_in_case: (b & 0x02) != 0,
            right_in_case: (b & 0x01) != 0,
        }
    }

    pub const fn any_worn(self) -> bool {
        self.left_worn || self.right_worn
    }

    pub const fn both_worn(self) -> bool {
        self.left_worn && self.right_worn
    }

    pub const fn is_target_worn(self, target: FindTarget) -> bool {
        match target {
            FindTarget::Left => self.left_worn,
            FindTarget::Right => self.right_worn,
            FindTarget::Both => self.any_worn(),
        }
    }
}

/// Decoded nibble-encoded firmware version (`0x32 0x26` -> `"3.2.2.6"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FirmwareVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
    pub build: u8,
}

impl FirmwareVersion {
    pub const fn new(major: u8, minor: u8, patch: u8, build: u8) -> Self {
        Self {
            major,
            minor,
            patch,
            build,
        }
    }

    pub fn from_nibbles(bytes: [u8; 2]) -> Self {
        Self {
            major: (bytes[0] >> 4) & 0x0F,
            minor: bytes[0] & 0x0F,
            patch: (bytes[1] >> 4) & 0x0F,
            build: bytes[1] & 0x0F,
        }
    }

    /// Parses a dotted firmware version string such as `"3.0.7.6"`.
    pub fn parse_dotted(s: &str) -> Option<Self> {
        let mut parts = s.trim().split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        let build = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            build,
        })
    }
}

impl std::fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}",
            self.major, self.minor, self.patch, self.build
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TargetInfo {
    pub name: Option<String>,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub battery: Option<BatterySnapshot>,
    pub color_type: Option<u8>,
    pub spatial_type: Option<u8>,
    pub virtual_surround_type: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceRunInfo {
    pub edr_address: Option<[u8; 6]>,
    pub ble_address: Option<[u8; 6]>,
    pub anc_status: Option<u8>,
    pub autoplay_status: Option<u8>,
}

impl DeviceRunInfo {
    /// Decodes inverted `autoplay_status` (tag `0x0A`: `0` = In-ear detection ON, non-zero = OFF).
    pub const fn wear_detection_enabled(&self) -> Option<bool> {
        match self.autoplay_status {
            Some(v) => Some(v == 0),
            None => None,
        }
    }
}

/// Primary noise control mode (`SET_TARGET_INFO` vendor type `0x04` and `0x0B` byte 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum NoiseMode {
    Off = 0x00,
    Anc = 0x01,
    Transparency = 0x02,
}

impl NoiseMode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x00 => Some(Self::Off),
            0x01 => Some(Self::Anc),
            0x02 => Some(Self::Transparency),
            _ => None,
        }
    }
}

/// How ANC depth (`0x0B` mode `0x01`) is presented in the UI based on cloud `NoiseExtra`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AncDepthControl {
    /// Discrete `2..=9` level buttons (e.g. Light / Balanced / Deep / Wind).
    Discrete(Vec<(u8, String)>),
    /// Continuous / multi-step slider (`>9` levels in Xiaomi cloud config).
    /// Wire byte is `levels[slider_index]` sent on `0x0B` as `[0x01, level_byte]`.
    Slider(Vec<u8>),
}

impl AncDepthControl {
    /// Default 3-level discrete ANC depth (`Light`, `Balanced`, `Deep`) when cloud `NoiseExtra`
    /// does not specify custom levels.
    pub fn standard_3_level() -> Self {
        Self::Discrete(vec![
            (1, "Light".to_string()),
            (0, "Balanced".to_string()),
            (2, "Deep".to_string()),
        ])
    }
}

/// Standard display label for an ANC depth wire byte (`0x0B` mode `0x01`).
pub fn anc_level_label(wire: u8) -> String {
    match wire {
        0 => "Balanced".to_string(),
        1 => "Light".to_string(),
        2 => "Deep".to_string(),
        3 => "Adaptive".to_string(),
        4 => "Wind resistance".to_string(),
        5 => "Deep+".to_string(),
        other => format!("Level {}", usize::from(other) + 1),
    }
}

/// Standard display label for a transparency wire byte (`0x0B` mode `0x02`).
pub fn transparency_level_label(wire: u8) -> String {
    match wire {
        0 => "Regular".to_string(),
        1 => "Enhance voice".to_string(),
        2 => "Enhance ambient sound".to_string(),
        3 => "Enhance voice+".to_string(),
        other => format!("Mode {}", usize::from(other) + 1),
    }
}

/// Default transparency modes (`0x0B` mode `0x02`) when cloud `NoiseExtra` does not list them.
pub fn standard_transparency_levels() -> Vec<(u8, String)> {
    vec![
        (0, "Regular".to_string()),
        (1, "Enhance voice".to_string()),
        (2, "Enhance ambient sound".to_string()),
    ]
}

/// Immersive commuting noise mode (`0x67`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CommuteMode {
    Off = 0,
    Flight = 1,
    Subway = 2,
    HighSpeedRail = 3,
}

impl CommuteMode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Off),
            1 => Some(Self::Flight),
            2 => Some(Self::Subway),
            3 => Some(Self::HighSpeedRail),
            _ => None,
        }
    }
}

/// Confirmed EQ preset IDs (`0x07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum EqPreset {
    Balanced = 0,
    Vocal = 1,
    Rock = 2,
    LegacyClassic = 3,
    Pop = 4,
    BassBoost = 5,
    TrebleBoost = 6,
    VolumeBoost = 7,
    Personalized = 10,
    Classic = 11,
    Legendary = 12,
    Soothing = 13,
    Harman = 14,
    HarmanMaster = 15,
    Standard = 16,
    Outdoor = 17,
    Underwater = 18,
    BalancedAlt = 21,
}

/// Mainstream Redmi/Xiaomi EQ presets matching Android Xiaomi Earbuds (`0x07`):
/// Balanced (`0`), Enhance bass (`5`), Enhance treble (`6`), Enhance voice (`1`), Custom (`10`).
pub const MAINSTREAM_EQ_PRESETS: &[EqPreset] = &[
    EqPreset::Balanced,
    EqPreset::BassBoost,
    EqPreset::TrebleBoost,
    EqPreset::Vocal,
    EqPreset::Personalized,
];

impl EqPreset {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Balanced),
            1 => Some(Self::Vocal),
            2 => Some(Self::Rock),
            3 => Some(Self::LegacyClassic),
            4 => Some(Self::Pop),
            5 => Some(Self::BassBoost),
            6 => Some(Self::TrebleBoost),
            7 => Some(Self::VolumeBoost),
            10 => Some(Self::Personalized),
            11 => Some(Self::Classic),
            12 => Some(Self::Legendary),
            13 => Some(Self::Soothing),
            14 => Some(Self::Harman),
            15 => Some(Self::HarmanMaster),
            16 => Some(Self::Standard),
            17 => Some(Self::Outdoor),
            18 => Some(Self::Underwater),
            21 => Some(Self::BalancedAlt),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Balanced | Self::BalancedAlt => "Balanced sound",
            Self::Standard => "Standard mode",
            Self::Vocal => "Enhance voice",
            Self::BassBoost => "Enhance bass",
            Self::TrebleBoost => "Enhance treble",
            Self::VolumeBoost => "Boost volume",
            Self::Personalized => "Custom",
            Self::Rock => "Rock",
            Self::Pop => "Pop",
            Self::Classic | Self::LegacyClassic => "Classic",
            Self::Legendary => "Audiophile",
            Self::Soothing => "Decrease bass",
            Self::Harman => "Harman AudioEFX",
            Self::HarmanMaster => "Harman Master",
            Self::Outdoor => "Outdoor mode",
            Self::Underwater => "Underwater mode",
        }
    }
}

/// Single band in a Custom EQ curve (`0x37`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EqBand {
    pub freq_hz: u16,
    pub gain_db: i8,
}

impl EqBand {
    /// Encodes signed gain dB into Xiaomi's sign-magnitude wire byte (`0x80 | |gain|` for `< 0`).
    /// Clamps `-128` to `-127` so negative values always fit in the 7-bit magnitude field.
    pub fn encode_gain(gain_db: i8) -> u8 {
        if gain_db >= 0 {
            gain_db.cast_unsigned()
        } else {
            0x80 | gain_db.max(-127).unsigned_abs()
        }
    }

    pub fn decode_gain(wire: u8) -> i8 {
        if (wire & 0x80) != 0 {
            -(wire & 0x7F).cast_signed()
        } else {
            wire.cast_signed()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEqState {
    pub mode: u8,
    pub gain_bound: u8,
    pub eq_id: u8,
    pub name: String,
    pub bands: Vec<EqBand>,
}

/// Packed spatial audio bitfield (`0x1E` read / `0x1D` write).
///
/// Bit 0: Dimensional audio enable
/// Bits 2..1: `mPreferenceSetting` (`1` = Low Latency when enabled)
/// Bit 3: Track head movement (`mHeadTrackingOpen`)
/// Bit 4: Virtual surround (`mVirtualSurroundOpen`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SpatialConfig {
    pub raw: u8,
}

impl SpatialConfig {
    pub const fn from_raw(raw: u8) -> Self {
        Self { raw: raw & 0x1F }
    }

    pub const fn spatial_enabled(self) -> bool {
        (self.raw & 0x01) != 0
    }

    pub const fn low_latency_pref(self) -> bool {
        ((self.raw >> 1) & 0x03) == 1
    }

    pub const fn head_tracking_enabled(self) -> bool {
        (self.raw & 0x08) != 0
    }

    pub const fn virtual_surround_enabled(self) -> bool {
        (self.raw & 0x10) != 0
    }

    /// Returns a new `SpatialConfig` with Dimensional audio updated.
    /// When enabling, sets `mPreferenceSetting = 1` (`0x02`).
    #[must_use]
    pub const fn with_spatial_enabled(self, enabled: bool) -> Self {
        let next = if enabled {
            (self.raw & !0x06) | 0x01 | 0x02
        } else {
            self.raw & !0x01
        };
        Self { raw: next & 0x1F }
    }

    /// Returns a new `SpatialConfig` with head tracking (bit 3) updated.
    #[must_use]
    pub const fn with_head_tracking(self, enabled: bool) -> Self {
        let next = if enabled {
            self.raw | 0x08
        } else {
            self.raw & !0x08
        };
        Self { raw: next & 0x1F }
    }

    /// Returns a new `SpatialConfig` with virtual surround (bit 4) updated.
    #[must_use]
    pub const fn with_virtual_surround(self, enabled: bool) -> Self {
        let next = if enabled {
            self.raw | 0x10
        } else {
            self.raw & !0x10
        };
        Self { raw: next & 0x1F }
    }
}

/// Dimensional audio engine mode (`0x0068`, `DOLBY_AUDIO_SPATIAL_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum SpatialAudioMode {
    #[default]
    Xiaomi = 0,
    Dolby = 1,
}

impl SpatialAudioMode {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Xiaomi),
            1 => Some(Self::Dolby),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Xiaomi => "Xiaomi dimensional audio",
            Self::Dolby => "Dolby Audio",
        }
    }
}

/// Immersive sound scene (`0x36`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum SoundScene {
    Standard = 1,
    Music = 2,
    Video = 3,
    Game = 4,
    Audiobook = 5,
}

impl SoundScene {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Standard),
            2 => Some(Self::Music),
            3 => Some(Self::Video),
            4 => Some(Self::Game),
            5 => Some(Self::Audiobook),
            _ => None,
        }
    }
}

/// Touch gesture trigger type (`0x02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum GestureType {
    DoubleTap = 1,
    TripleTap = 2,
    LongPress = 3,
    SingleTap = 4,
    Swipe = 5,
}

impl GestureType {
    /// Display order matching the official Xiaomi Earbuds Gestures screen.
    pub const DISPLAY_ORDER: [Self; 5] = [
        Self::SingleTap,
        Self::DoubleTap,
        Self::TripleTap,
        Self::LongPress,
        Self::Swipe,
    ];

    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::DoubleTap),
            2 => Some(Self::TripleTap),
            3 => Some(Self::LongPress),
            4 => Some(Self::SingleTap),
            5 => Some(Self::Swipe),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::SingleTap => "Single tap",
            Self::DoubleTap => "Double tap",
            Self::TripleTap => "Triple tap",
            Self::LongPress => "Press and hold",
            Self::Swipe => "Swipe",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::SingleTap => "Tap earphone once",
            Self::DoubleTap => "Tap earphone twice",
            Self::TripleTap => "Tap earphone three times",
            Self::LongPress => "Press and hold for 2 seconds",
            Self::Swipe => "Swipe up or down on the stem",
        }
    }

    /// Universal desktop-safe actions available for this gesture trigger.
    pub const fn allowed_actions(self) -> &'static [GestureAction] {
        match self {
            Self::SingleTap | Self::DoubleTap | Self::TripleTap => &[
                GestureAction::None,
                GestureAction::PlayPause,
                GestureAction::PreviousTrack,
                GestureAction::NextTrack,
                GestureAction::VolumeUp,
                GestureAction::VolumeDown,
                GestureAction::VoiceAssistant,
            ],
            Self::LongPress => &[
                GestureAction::NoiseControlCycle,
                GestureAction::VoiceAssistant,
                GestureAction::LowLatencyMode,
                GestureAction::None,
            ],
            Self::Swipe => &[
                GestureAction::None,
                GestureAction::VolumeChange,
                GestureAction::PreviousNext,
            ],
        }
    }
}

/// Which earbud side a gesture or noise-cycle setting applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GestureSide {
    Left,
    Right,
}

/// In-scope touch gesture actions (`0x02`, excluding phone-only translation / photo / record).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum GestureAction {
    VoiceAssistant = 0,
    PlayPause = 1,
    PreviousTrack = 2,
    NextTrack = 3,
    VolumeUp = 4,
    VolumeDown = 5,
    NoiseControlCycle = 6,
    LowLatencyMode = 7,
    None = 8,
    VolumeChange = 11,
    PreviousNext = 13,
}

impl GestureAction {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::VoiceAssistant),
            1 => Some(Self::PlayPause),
            2 => Some(Self::PreviousTrack),
            3 => Some(Self::NextTrack),
            4 => Some(Self::VolumeUp),
            5 => Some(Self::VolumeDown),
            6 => Some(Self::NoiseControlCycle),
            7 => Some(Self::LowLatencyMode),
            8 => Some(Self::None),
            11 => Some(Self::VolumeChange),
            13 => Some(Self::PreviousNext),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::VoiceAssistant => "Voice assistant",
            Self::None => "None",
            Self::PlayPause => "Play/Pause",
            Self::PreviousTrack => "Previous song",
            Self::NextTrack => "Next song",
            Self::VolumeUp => "Volume up",
            Self::VolumeDown => "Volume down",
            Self::NoiseControlCycle => "Noise cancellation",
            Self::LowLatencyMode => "Low latency",
            Self::VolumeChange => "Adjust volume",
            Self::PreviousNext => "Previous/next song",
        }
    }
}

/// Raw gesture action preserving phone-only or future firmware action codes without clobbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GestureActionValue {
    Known(GestureAction),
    Other(u8),
}

impl GestureActionValue {
    pub const fn from_u8(v: u8) -> Self {
        match GestureAction::from_u8(v) {
            Some(action) => Self::Known(action),
            None => Self::Other(v),
        }
    }

    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Known(action) => action as u8,
            Self::Other(raw) => raw,
        }
    }

    pub fn display_label(self) -> String {
        match self {
            Self::Known(action) => action.label().to_string(),
            Self::Other(0x09) => "Take photo".to_string(),
            Self::Other(0x0A) => "Record audio".to_string(),
            Self::Other(0x0C) => "AI Subtitles".to_string(),
            Self::Other(raw) => format!("Custom (0x{raw:02X})"),
        }
    }
}

/// One decoded 3-byte gesture mapping entry from config `0x02`.
///
/// `None` on a side indicates the `0xFF` unchanged/unavailable sentinel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GestureEntry {
    pub gesture: GestureType,
    pub left: Option<GestureActionValue>,
    pub right: Option<GestureActionValue>,
}

impl GestureEntry {
    pub const fn action_for(self, side: GestureSide) -> Option<GestureActionValue> {
        match side {
            GestureSide::Left => self.left,
            GestureSide::Right => self.right,
        }
    }

    pub fn set_action(&mut self, side: GestureSide, value: GestureActionValue) {
        match side {
            GestureSide::Left => self.left = Some(value),
            GestureSide::Right => self.right = Some(value),
        }
    }

    /// Merges a partial `0xF3`/`0xF4` update without clobbering sides marked `0xFF` (`None`).
    pub fn merge_from(&mut self, incoming: Self) {
        if incoming.left.is_some() {
            self.left = incoming.left;
        }
        if incoming.right.is_some() {
            self.right = incoming.right;
        }
    }
}

/// Per-ear long-press noise control cycle bitmask (`0x0A`).
///
/// Bit 0 (`0x01`) = Off, Bit 1 (`0x02`) = ANC, Bit 2 (`0x04`) = Transparency.
/// Upper bits (3..7) are preserved verbatim on read-modify-write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NoiseCycleMask {
    pub raw: u8,
}

impl NoiseCycleMask {
    pub const OFF_BIT: u8 = 0x01;
    pub const ANC_BIT: u8 = 0x02;
    pub const TRANSPARENCY_BIT: u8 = 0x04;
    const MODE_BITS_MASK: u8 = Self::OFF_BIT | Self::ANC_BIT | Self::TRANSPARENCY_BIT;

    pub const fn from_raw(raw: u8) -> Self {
        Self { raw }
    }

    pub const fn raw(self) -> u8 {
        self.raw
    }

    pub const fn off(self) -> bool {
        (self.raw & Self::OFF_BIT) != 0
    }

    pub const fn anc(self) -> bool {
        (self.raw & Self::ANC_BIT) != 0
    }

    pub const fn transparency(self) -> bool {
        (self.raw & Self::TRANSPARENCY_BIT) != 0
    }

    pub const fn is_mode_enabled(self, mode: NoiseMode) -> bool {
        match mode {
            NoiseMode::Off => self.off(),
            NoiseMode::Anc => self.anc(),
            NoiseMode::Transparency => self.transparency(),
        }
    }

    pub const fn enabled_count(self) -> u32 {
        (self.raw & Self::MODE_BITS_MASK).count_ones()
    }

    /// Returns a new mask with `mode` updated while preserving upper reserved bits (3..7).
    #[must_use]
    pub const fn with_mode(self, mode: NoiseMode, enabled: bool) -> Self {
        let bit = match mode {
            NoiseMode::Off => Self::OFF_BIT,
            NoiseMode::Anc => Self::ANC_BIT,
            NoiseMode::Transparency => Self::TRANSPARENCY_BIT,
        };
        let next = if enabled {
            self.raw | bit
        } else {
            self.raw & !bit
        };
        Self { raw: next }
    }
}

/// Target for Find Device (`0x09`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum FindTarget {
    Left = 1,
    Right = 2,
    Both = 3,
}

impl FindTarget {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Left),
            2 => Some(Self::Right),
            3 => Some(Self::Both),
            _ => None,
        }
    }
}

/// Which fit test protocol an earbud model implements:
/// - `EarTip` (`func_id = 3003`): `0x0005` start/stop + `0x0006` `0xF4` notify.
/// - `EarCanal` (`func_id = 3013`): `0x003C` start/stop + `0x003D` `0xF4` notify.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FitTestKind {
    EarTip,
    EarCanal,
}

impl FitTestKind {
    /// Writable `SET_DEVICE_CONFIG` (`0xF2`) ID used to start (`[0x01]`) and stop (`[0x00]`) the test.
    pub const fn control_config_id(self) -> u16 {
        match self {
            Self::EarTip => crate::commands::config_id::FIT_TEST_CONTROL,
            Self::EarCanal => crate::commands::config_id::EAR_FIT_TEST,
        }
    }

    /// `NOTIFY_DEVICE_CONFIG` (`0xF4`) ID on which firmware reports readiness (`3`), errors (`9`/`10`),
    /// and final per-ear seal quality (`1`/`2`/`4`).
    pub const fn result_config_id(self) -> u16 {
        match self {
            Self::EarTip => crate::commands::config_id::FIT_TEST_RESULT,
            Self::EarCanal => crate::commands::config_id::EAR_CANAL_FIT_RESULT,
        }
    }

    /// Section title for this fit test flow.
    pub const fn title(self) -> &'static str {
        match self {
            Self::EarTip => "Ear tip fit test",
            Self::EarCanal => "Fit test",
        }
    }

    /// Description for this fit test flow.
    pub const fn description(self) -> &'static str {
        match self {
            Self::EarTip => {
                "Learn which ear tips provide the most comfortable fit and best acoustic performance."
            }
            Self::EarCanal => {
                "This feature will choose the right earphone tips for you based on the size and shape of your ear canal. This information will be used to improve sound quality and noise cancellation."
            }
        }
    }
}

/// Per-ear seal result reported on `0x0006` (`3003`) or `0x003D` (`3013`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum FitQuality {
    Unknown = 0,
    Good = 1,
    Adjust = 2,
}

impl FitQuality {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Good,
            2 | 4 => Self::Adjust,
            _ => Self::Unknown,
        }
    }
}

/// Decoded `NOTIFY_DEVICE_CONFIG` (`0xF4`) event from `0x0006` (`3003`) or `0x003D` (`3013`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitTestEvent {
    /// Firmware signaled code `3`: earbuds are ready — host should begin looping the acoustic cue.
    ReadyStartAudio,
    /// Code `9`: one or both earphones are not worn in the user's ears.
    NotInEars,
    /// Code `10`: an active phone/HFP call blocks the fit test.
    InCall,
    /// Both sides reported final seal quality (`1` = Good, `2`/`4` = Adjust).
    Result { left: FitQuality, right: FitQuality },
    /// Intermediate or unrecognized payload while test is still running.
    Pending,
}

/// Notification / prompt chime volume (`0x00A1`, `DeviceConfigNotificationVolume`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationVolume {
    pub current: u8,
    pub recommended: u8,
    pub max: u8,
    pub min: u8,
}

impl Default for NotificationVolume {
    fn default() -> Self {
        Self {
            current: 66,
            recommended: 66,
            max: 100,
            min: 0,
        }
    }
}

/// Voice detection / conversation awareness setting (`0x000D`, `CallListenerConfig`).
///
/// Wire format: 2 bytes `[is_open (0|1), resume_seconds (0, 5, 10, 15, 255=keep on)]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VoiceDetectionMode {
    #[default]
    Off,
    Resume5s,
    Resume10s,
    Resume15s,
    KeepOn,
}

impl VoiceDetectionMode {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Resume5s,
        Self::Resume10s,
        Self::Resume15s,
        Self::KeepOn,
    ];

    pub const fn from_wire(is_open: bool, seconds: u8) -> Option<Self> {
        if !is_open || seconds == 0 {
            return Some(Self::Off);
        }
        match seconds {
            5 => Some(Self::Resume5s),
            10 => Some(Self::Resume10s),
            15 => Some(Self::Resume15s),
            255 => Some(Self::KeepOn),
            _ => None,
        }
    }

    pub const fn to_wire(self) -> [u8; 2] {
        match self {
            Self::Off => [0, 0],
            Self::Resume5s => [1, 5],
            Self::Resume10s => [1, 10],
            Self::Resume15s => [1, 15],
            Self::KeepOn => [1, 255],
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Resume5s => "5 secs",
            Self::Resume10s => "10 secs",
            Self::Resume15s => "15 secs",
            Self::KeepOn => "Keep on",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_rcsp_and_advert_bytes_decode_cleanly() {
        assert_eq!(BatteryCell::from_rcsp_byte(0xFF).percent, None);
        assert_eq!(BatteryCell::from_rcsp_byte(101).percent, None);
        assert_eq!(
            BatteryCell::from_rcsp_byte(0x80 | 0x41),
            BatteryCell {
                percent: Some(65),
                charging: Some(true),
            }
        );
        let snap = BatterySnapshot::from_rcsp_array(&[80, 0x80 | 0x5A, 50]);
        assert_eq!(snap.left.percent, Some(80));
        assert_eq!(snap.right.percent, Some(90));
        assert_eq!(snap.right.charging, Some(true));
        assert_eq!(snap.case.percent, Some(50));
    }

    #[test]
    fn eq_gain_round_trips_across_signed_range() {
        for g in -127i8..=127i8 {
            assert_eq!(EqBand::decode_gain(EqBand::encode_gain(g)), g);
        }
        assert_eq!(EqBand::decode_gain(EqBand::encode_gain(-128)), -127);
    }

    #[test]
    fn run_info_wear_detection_is_inverted() {
        let mut info = DeviceRunInfo::default();
        assert_eq!(info.wear_detection_enabled(), None);
        info.autoplay_status = Some(0);
        assert_eq!(info.wear_detection_enabled(), Some(true));
        info.autoplay_status = Some(1);
        assert_eq!(info.wear_detection_enabled(), Some(false));
    }

    #[test]
    fn spatial_config_masks_and_preserves_head_tracking_bit() {
        let cfg = SpatialConfig::from_raw(0xE0 | 0b01000);
        assert_eq!(cfg.raw, 0b01000);
        let toggled = cfg.with_spatial_enabled(true).with_virtual_surround(true);
        assert!(toggled.spatial_enabled());
        assert!(toggled.virtual_surround_enabled());
        assert_eq!(toggled.raw & 0b01000, 0b01000);
    }

    #[test]
    fn noise_cycle_mask_preserves_reserved_bits_and_counts_modes() {
        let mask = NoiseCycleMask::from_raw(0x20 | 0x06);
        assert!(!mask.off());
        assert!(mask.anc());
        assert!(mask.transparency());
        assert_eq!(mask.enabled_count(), 2);

        let all = mask.with_mode(NoiseMode::Off, true);
        assert_eq!(all.raw(), 0x27);
        assert_eq!(all.enabled_count(), 3);

        let no_anc = all.with_mode(NoiseMode::Anc, false);
        assert_eq!(no_anc.raw(), 0x25);
        assert_eq!(no_anc.enabled_count(), 2);
    }

    #[test]
    fn wear_status_and_battery_merge_and_spatial_head_tracking() {
        let wear = WearStatus::from_byte(0x0C);
        assert!(wear.both_worn());
        assert!(!wear.left_in_case && !wear.right_in_case);

        let left_only = WearStatus::from_byte(0x09);
        assert!(left_only.left_worn && !left_only.right_worn && left_only.right_in_case);
        assert!(left_only.is_target_worn(FindTarget::Left));
        assert!(!left_only.is_target_worn(FindTarget::Right));
        assert!(left_only.is_target_worn(FindTarget::Both));

        let partial = BatterySnapshot::from_rcsp_array(&[78, 74]);
        assert_eq!(partial.left.percent, Some(78));
        assert_eq!(partial.right.percent, Some(74));
        assert_eq!(partial.case.percent, None);

        let absent = BatterySnapshot::from_rcsp_array(&[0xFF, 74, 0xFF]);
        assert_eq!(absent.left.percent, None);
        assert_eq!(absent.right.percent, Some(74));
        assert_eq!(absent.case.percent, None);

        let cfg = SpatialConfig::from_raw(0x00).with_spatial_enabled(true);
        assert!(cfg.spatial_enabled());
        assert!(cfg.low_latency_pref());
        let with_ht = cfg.with_head_tracking(true);
        assert!(with_ht.head_tracking_enabled());
        assert_eq!(SpatialAudioMode::from_u8(0), Some(SpatialAudioMode::Xiaomi));
        assert_eq!(SpatialAudioMode::from_u8(1), Some(SpatialAudioMode::Dolby));
    }

    #[test]
    fn from_advert_byte_decodes_bit7_charging() {
        assert_eq!(
            BatteryCell::from_advert_byte(85),
            BatteryCell {
                percent: Some(85),
                charging: None
            }
        );
        assert_eq!(
            BatteryCell::from_advert_byte(0x80 | 0x55),
            BatteryCell {
                percent: Some(85),
                charging: Some(true)
            }
        );
        assert_eq!(
            BatteryCell::from_advert_byte(0x80),
            BatteryCell {
                percent: Some(0),
                charging: Some(true)
            }
        );
        assert_eq!(BatteryCell::from_advert_byte(0xFF), BatteryCell::default());
        assert_eq!(BatteryCell::from_advert_byte(101), BatteryCell::default());
        assert_eq!(
            BatteryCell::from_advert_byte(0x80 | 0x65),
            BatteryCell::default()
        );
    }
}
