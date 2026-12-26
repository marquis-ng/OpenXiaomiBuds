//! Xiaomi cloud product catalog (`product/get_product_list`) schema and capability overlay.
//!
//! Endpoint: `POST https://tws.wear.xiaomiwear.com/twswear/product/get_product_list`

use std::collections::HashMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::commands::config_id;
use crate::models::{
    AncDepthControl, EqPreset, FirmwareVersion, FitTestKind, GestureType, SoundScene,
    SpatialAudioMode, anc_level_label, transparency_level_label,
};

/// Outer response envelope (`BaseResult<ProductListResp>`).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProductListEnvelope {
    pub code: i32,
    #[serde(default)]
    pub msg: String,
    pub result: Option<ProductListResp>,
}

impl ProductListEnvelope {
    /// Matches `BaseResponse.isSuccess()` (`code == 0 || code == 200`).
    pub const fn is_success(&self) -> bool {
        self.code == 0 || self.code == 200
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

/// Payload inside `result`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ProductListResp {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub last_modify_time: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tw_product_list: Vec<CloudDeviceInfo>,
}

/// One earbud product entry returned by Xiaomi's catalog API.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CloudDeviceInfo {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub vid: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub pid: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub model: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub extra_info: Option<DeviceExtraInfo>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub func_list: Vec<DeviceFunction>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub icon_static: Vec<DeviceStaticImg>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DeviceExtraInfo {
    #[serde(default)]
    pub sale_model: Option<String>,
    #[serde(default)]
    pub default_color: Option<i32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DeviceFunction {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub func_id: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub group_id: u32,
    #[serde(default)]
    pub extra_data: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DeviceStaticImg {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub color: i32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub icon_url: String,
}

/// Wear-status requirement for changing ANC/Transparency mode on a device model.
/// Matches APK `NoiseReductionVM.noWearSettingNoise` / `oneEarSettingNoise`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseWearRequirement {
    /// Device allows changing ANC/Transparency without wearing any earbud (`ancWearType == 1` or `N76`/`N76G`/`K73`/`K75`).
    None,
    /// Device allows changing ANC/Transparency with at least one earbud worn (`ancWearType == 2` or `M75A`/`N77`/`N77Ip`/`L71+OTA4`).
    OneEar,
    /// Standard behavior: ANC requires both earbuds worn; Transparency requires at least one worn.
    BothEars,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct GestureActionExtra {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    click_action: Vec<u8>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    noise_ctrl: Vec<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NoiseOtaEntry {
    #[serde(
        default,
        rename = "fw_version",
        alias = "fwVersion",
        alias = "earPhoneVersion",
        deserialize_with = "deserialize_null_default"
    )]
    fw_version: String,
    #[serde(default, rename = "gears", alias = "otaLevels", alias = "tws_gear")]
    tws_gear: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NoiseExtra {
    #[serde(default)]
    auto_fit: Option<u8>,
    #[serde(default)]
    auto: Option<serde_json::Value>,
    #[serde(default)]
    tws_gear: Option<Vec<u8>>,
    #[serde(
        default,
        rename = "ota_tws_gear",
        alias = "otaList",
        deserialize_with = "deserialize_null_default"
    )]
    ota_list: Vec<NoiseOtaEntry>,
    #[serde(default, rename = "anc_wear_type", alias = "ancWearType")]
    anc_wear_type: Option<u8>,
}

enum SoundEffectResolution {
    Unspecified,
    BlockedByFirmware,
    Presets(Vec<EqPreset>),
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SpatialAudioExtra {
    #[serde(default, rename = "isNotSupportAptxAdaptive96k")]
    is_not_support_aptx_adaptive_96k: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AudioModeExtra {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    mode: Vec<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct FwVerExtra {
    #[serde(default, rename = "fwVer", alias = "fw_version")]
    fw_ver: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SoundEffectEntry {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    fw_version: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    effects: Vec<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SoundEffectExtra {
    #[serde(default)]
    sound_effect: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    ota_sound_effect: Vec<SoundEffectEntry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SoundRenderInner {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    scenes: Vec<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SoundRenderExtra {
    #[serde(default)]
    sound_render: Option<SoundRenderInner>,
}

/// Cached local representation of Xiaomi's earbud catalog (`%LOCALAPPDATA%\OpenXiaomiBuds\product_catalog.json`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ProductCatalog {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub last_modify_time: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<CloudDeviceInfo>,
}

impl ProductCatalog {
    /// Looks up a product by 16-bit `(vid, pid)` (case-insensitive hex match).
    pub fn find_by_vid_pid(&self, vid: u16, pid: u16) -> Option<&CloudDeviceInfo> {
        self.products
            .iter()
            .find(|p| p.vid_u16() == Some(vid) && p.pid_u16() == Some(pid))
    }

    /// Looks up a product by Bluetooth display name (case-insensitive match, normalizing NBSP),
    /// used to show product artwork even before the first live RCSP session connects.
    pub fn find_by_name(&self, name: &str) -> Option<&CloudDeviceInfo> {
        let target = normalize_product_name(name);
        if target.is_empty() {
            return None;
        }
        self.products
            .iter()
            .find(|p| normalize_product_name(&p.name).eq_ignore_ascii_case(&target))
    }

    /// Merges an incremental or full `ProductListResp` into this catalog.
    pub fn merge_resp(&mut self, resp: ProductListResp) {
        if resp.last_modify_time > 0 {
            self.last_modify_time = resp.last_modify_time;
        }
        if resp.tw_product_list.is_empty() {
            return;
        }
        let mut by_key: HashMap<(u16, u16), usize> = HashMap::new();
        let mut by_fallback: HashMap<(String, String), usize> = HashMap::new();
        for (idx, p) in self.products.iter().enumerate() {
            if let (Some(v), Some(pid)) = (p.vid_u16(), p.pid_u16()) {
                by_key.entry((v, pid)).or_insert(idx);
            } else {
                by_fallback
                    .entry((
                        p.model.trim().to_ascii_lowercase(),
                        normalize_product_name(&p.name).to_ascii_lowercase(),
                    ))
                    .or_insert(idx);
            }
        }
        for incoming in resp.tw_product_list {
            if let (Some(v), Some(pid)) = (incoming.vid_u16(), incoming.pid_u16()) {
                if let Some(&existing_idx) = by_key.get(&(v, pid)) {
                    self.products[existing_idx] = incoming;
                    continue;
                }
                by_key.insert((v, pid), self.products.len());
                self.products.push(incoming);
            } else {
                let key = (
                    incoming.model.trim().to_ascii_lowercase(),
                    normalize_product_name(&incoming.name).to_ascii_lowercase(),
                );
                if let Some(&existing_idx) = by_fallback.get(&key) {
                    self.products[existing_idx] = incoming;
                    continue;
                }
                by_fallback.insert(key, self.products.len());
                self.products.push(incoming);
            }
        }
    }
}

impl CloudDeviceInfo {
    pub fn vid_u16(&self) -> Option<u16> {
        parse_hex_u16(&self.vid)
    }

    pub fn pid_u16(&self) -> Option<u16> {
        parse_hex_u16(&self.pid)
    }

    /// Official sales model number (e.g. `"M2549E1"`) shown on the About device page.
    pub fn sales_model(&self) -> Option<&str> {
        self.extra_info
            .as_ref()
            .and_then(|e| e.sale_model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Resolves the static product image URL strictly for a known `color_type` (`GET_TARGET_INFO`
    /// tag `0x0D`), without falling back to `extra_info.default_color`.
    pub fn icon_url_for_exact_color(&self, color_type: u8) -> Option<&str> {
        let target = i32::from(color_type);
        self.icon_static
            .iter()
            .find(|i| i.color == target && !i.icon_url.trim().is_empty())
            .map(|i| i.icon_url.trim())
    }

    /// Resolves the static product image URL for `color_type` (`GET_TARGET_INFO` tag `0x0D`),
    /// falling back to `extra_info.default_color`, then the first non-empty `icon_static` entry.
    pub fn icon_url_for_color(&self, color_type: Option<u8>) -> Option<&str> {
        if let Some(url) = color_type.and_then(|c| self.icon_url_for_exact_color(c)) {
            return Some(url);
        }
        if let Some(def) = self.extra_info.as_ref().and_then(|e| e.default_color)
            && let Some(img) = self
                .icon_static
                .iter()
                .find(|i| i.color == def && !i.icon_url.trim().is_empty())
        {
            return Some(img.icon_url.trim());
        }
        self.icon_static
            .iter()
            .map(|i| i.icon_url.trim())
            .find(|u| !u.is_empty())
    }

    fn parse_extra_json<T: DeserializeOwned>(raw: &str) -> Option<T> {
        // Some Xiaomi catalog entries (e.g. Buds 4 Pro) contain a full-width comma `，` in JSON.
        let repaired = raw.replace('\u{FF0C}', ",");
        serde_json::from_str(&repaired).ok()
    }

    fn func_extras<'a, T: DeserializeOwned + 'a>(
        &'a self,
        func_ids: &'a [u32],
    ) -> impl Iterator<Item = T> + 'a {
        self.func_list
            .iter()
            .filter(move |f| func_ids.contains(&f.func_id))
            .filter_map(|f| f.extra_data.as_deref())
            .filter_map(Self::parse_extra_json)
    }

    fn func_extras_by_priority<'a, T: DeserializeOwned + 'a>(
        &'a self,
        func_ids: &'a [u32],
    ) -> impl Iterator<Item = T> + 'a {
        func_ids.iter().flat_map(move |&fid| {
            self.func_list
                .iter()
                .filter(move |f| f.func_id == fid)
                .filter_map(|f| f.extra_data.as_deref())
                .filter_map(Self::parse_extra_json)
        })
    }

    /// Returns `true` if `func_id` is present in `func_list`.
    pub fn has_function(&self, func_id: u32) -> bool {
        self.func_list.iter().any(|f| f.func_id == func_id)
    }

    /// Resolves the cloud-declared fit test protocol (`3003` -> `EarTip`, `3013` -> `EarCanal`).
    pub fn fit_test_kind(&self) -> Option<FitTestKind> {
        if self.has_function(3003) {
            Some(FitTestKind::EarTip)
        } else if self.has_function(3013) {
            Some(FitTestKind::EarCanal)
        } else {
            None
        }
    }

    /// Cloud `func_id` gate for Adaptive ANC (`0x0025`, `AUTO_NOISE`).
    ///
    /// Checks `auto_fit == 1` (or legacy `auto != null`) in the `extra_data` JSON of
    /// `1002`/`1003`/`1006`/`1007`, falling back to `1003 || 1006` only when no `extra_data`
    /// is attached to any `100x` noise-reduction function.
    pub fn supports_auto_noise(&self) -> bool {
        let mut saw_extra = false;
        for parsed in self.func_extras::<NoiseExtra>(&[1002, 1003, 1006, 1007]) {
            saw_extra = true;
            let auto_truthy = parsed.auto.as_ref().is_some_and(|v| match v {
                serde_json::Value::Bool(b) => *b,
                serde_json::Value::Number(n) => n.as_u64() == Some(1),
                serde_json::Value::Object(m) => !m.is_empty(),
                serde_json::Value::Array(a) => !a.is_empty(),
                _ => false,
            });
            if parsed.auto_fit == Some(1) || auto_truthy {
                return true;
            }
        }
        if saw_extra {
            false
        } else {
            self.has_function(1003) || self.has_function(1006)
        }
    }

    /// Resolves ANC depth wire gears (`tws_gear`) from `func_id` `1002`/`1003`/`1006`/`1007`.
    pub fn anc_gears(&self) -> Option<Vec<u8>> {
        self.func_extras::<NoiseExtra>(&[1002, 1003, 1006, 1007])
            .filter_map(|p| p.tws_gear)
            .find(|g| !g.is_empty())
    }

    /// Resolves ANC depth UI control from cloud `tws_gear` (`func_id` `1002`/`1003`/`1006`/`1007`).
    ///
    /// Matches the official Xiaomi Earbuds rule:
    /// - `>9` gears -> continuous slider
    /// - `2..=9` gears -> discrete buttons
    /// - `1` gear -> `Some(None)` (single fixed ANC level, no depth selector)
    /// - absent -> `None` (caller may fall back to standard 3-level buttons)
    pub fn anc_depth_control(&self) -> Option<Option<AncDepthControl>> {
        // Matches APK `NoiseReductionVM.getNoiseReductionStr()`: L71 hides manual ANC depth options.
        if self.is_l71() {
            return Some(None);
        }
        let gears = self.anc_gears()?;
        if gears.len() <= 1 {
            return Some(None);
        }
        if gears.len() > 9 {
            return Some(Some(AncDepthControl::Slider(gears)));
        }
        let discrete = gears
            .into_iter()
            .map(|wire| (wire, anc_level_label(wire)))
            .collect();
        Some(Some(AncDepthControl::Discrete(discrete)))
    }

    /// Resolves transparency mode options from cloud `otaList` / `tws_gear` on `func_id` `1004`/`1005`.
    pub fn transparency_levels(&self) -> Option<Vec<(u8, String)>> {
        self.transparency_levels_for_fw(None)
    }

    /// Firmware-aware variant matching APK `NoiseReductionVM.getTransGears(NoiseExtra)` (`ota_tws_gear` before `tws_gear`).
    pub fn transparency_levels_for_fw(
        &self,
        fw_version: Option<FirmwareVersion>,
    ) -> Option<Vec<(u8, String)>> {
        for parsed in self.func_extras::<NoiseExtra>(&[1004, 1005]) {
            if let Some(fw) = fw_version {
                // APK `NoiseReductionVM.getTransGears` takes the last matching entry unconditionally.
                let mut matched_entry: Option<Option<&[u8]>> = None;
                for ota in &parsed.ota_list {
                    if let Some(req) = FirmwareVersion::parse_dotted(&ota.fw_version)
                        && fw >= req
                    {
                        matched_entry = Some(ota.tws_gear.as_deref());
                    }
                }
                if let Some(maybe_gears) = matched_entry {
                    return maybe_gears.filter(|g| !g.is_empty()).map(|gears| {
                        gears
                            .iter()
                            .copied()
                            .map(|wire| (wire, transparency_level_label(wire)))
                            .collect()
                    });
                }
            }
            if let Some(gears) = parsed.tws_gear
                && !gears.is_empty()
            {
                return Some(
                    gears
                        .into_iter()
                        .map(|wire| (wire, transparency_level_label(wire)))
                        .collect(),
                );
            }
        }
        None
    }

    /// Returns whether transparency mode is supported (`!NoiseReductionVM.noTrans()`).
    /// Returns `None` when `func_list` is empty (uncataloged device).
    pub fn supports_transparency(&self, fw_version: Option<FirmwareVersion>) -> Option<bool> {
        if self.func_list.is_empty() {
            return None;
        }
        if !self.has_function(1004) && !self.has_function(1005) {
            return Some(false);
        }
        if self.transparency_levels_for_fw(fw_version).is_some() {
            return Some(true);
        }
        // Matches APK `getTransGears(null) == null` -> `noTrans() == true`:
        // if `1004`/`1005` has empty gears or no extra_data at all, transparency is unavailable.
        Some(false)
    }

    /// Resolves EQ presets declared in `func_id` `2006`/`2016` `extra_data`, applying any
    /// qualifying `ota_sound_effect` override for `fw_version`.
    fn base_sound_effect_presets(
        parsed: &SoundEffectExtra,
        fw_version: Option<FirmwareVersion>,
    ) -> SoundEffectResolution {
        let Some(val) = parsed.sound_effect.as_ref() else {
            return SoundEffectResolution::Unspecified;
        };
        let ids: Vec<u8> = if let Some(arr) = val.as_array() {
            arr.iter()
                .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect()
        } else if let Ok(entry) = serde_json::from_value::<SoundEffectEntry>(val.clone()) {
            if let Some(fw) = fw_version
                && !entry.fw_version.trim().is_empty()
                && let Some(req) = FirmwareVersion::parse_dotted(&entry.fw_version)
                && fw < req
            {
                return SoundEffectResolution::BlockedByFirmware;
            }
            entry.effects
        } else {
            Vec::new()
        };
        let presets: Vec<EqPreset> = ids.into_iter().filter_map(EqPreset::from_u8).collect();
        if presets.is_empty() {
            SoundEffectResolution::Unspecified
        } else {
            SoundEffectResolution::Presets(presets)
        }
    }

    fn resolve_eq_presets(&self, fw_version: Option<FirmwareVersion>) -> SoundEffectResolution {
        // APK `SoundEffectVM.requestSupportiveSoundEffects` checks `2006` first; if it has valid
        // extraInfo, `2016` and `ota_sound_effect` are skipped.
        let mut saw_fw_block = false;
        for parsed in self.func_extras_by_priority::<SoundEffectExtra>(&[2006, 2016]) {
            let mut selected_presets: Option<Vec<EqPreset>> = None;
            if let Some(fw) = fw_version {
                // APK picks the last matching `ota_sound_effect` entry in array order (`fw >= req`).
                for ota in &parsed.ota_sound_effect {
                    let presets: Vec<EqPreset> = ota
                        .effects
                        .iter()
                        .copied()
                        .filter_map(EqPreset::from_u8)
                        .collect();
                    if presets.is_empty() {
                        continue;
                    }
                    let Some(req) = FirmwareVersion::parse_dotted(&ota.fw_version) else {
                        continue;
                    };
                    if fw >= req {
                        selected_presets = Some(presets);
                    }
                }
            }

            if let Some(presets) = selected_presets {
                return SoundEffectResolution::Presets(presets);
            }

            match Self::base_sound_effect_presets(&parsed, fw_version) {
                SoundEffectResolution::Presets(presets) => {
                    return SoundEffectResolution::Presets(presets);
                }
                SoundEffectResolution::BlockedByFirmware => {
                    saw_fw_block = true;
                }
                SoundEffectResolution::Unspecified => {}
            }
        }
        if saw_fw_block {
            SoundEffectResolution::BlockedByFirmware
        } else {
            SoundEffectResolution::Unspecified
        }
    }

    pub fn eq_presets(&self, fw_version: Option<FirmwareVersion>) -> Option<Vec<EqPreset>> {
        match self.resolve_eq_presets(fw_version) {
            SoundEffectResolution::Presets(presets) => Some(presets),
            SoundEffectResolution::BlockedByFirmware | SoundEffectResolution::Unspecified => None,
        }
    }

    /// Resolves supported Scene Rendering modes from `func_id` `2009` `sound_render.scenes`.
    pub fn supported_scenes(&self) -> Option<Vec<SoundScene>> {
        self.func_extras::<SoundRenderExtra>(&[2009])
            .filter_map(|p| p.sound_render)
            .map(|r| {
                r.scenes
                    .into_iter()
                    .filter_map(SoundScene::from_u8)
                    .collect::<Vec<_>>()
            })
            .find(|scenes| !scenes.is_empty())
    }

    /// Cloud `func_id` gate for head tracking (`2004`). Returns `None` when `func_list` is empty.
    pub fn supports_head_tracking(&self) -> Option<bool> {
        if self.func_list.is_empty() {
            return None;
        }
        Some(self.has_function(2004))
    }

    /// Cloud `func_id` gate for in-ear / wear detection (`3002`). Returns `None` when `func_list` is empty.
    pub fn supports_wear_detection(&self) -> Option<bool> {
        if self.func_list.is_empty() {
            return None;
        }
        Some(self.has_function(3002))
    }

    /// Maps an RCSP `config_id` to its cloud `func_id` gate without a known firmware version.
    ///
    /// Returns `None` if `func_list` is empty or the config is not gated by a specific `func_id`.
    pub fn allows_config(&self, cfg_id: u16) -> Option<bool> {
        self.allows_config_for_fw(cfg_id, None)
    }

    /// Maps an RCSP `config_id` to its cloud `func_id` gate, honoring firmware-gated
    /// `ota_sound_effect` overrides for `CUSTOM_EQ` when `fw_version` is known.
    pub fn allows_config_for_fw(
        &self,
        cfg_id: u16,
        fw_version: Option<FirmwareVersion>,
    ) -> Option<bool> {
        if self.func_list.is_empty() {
            return None;
        }
        let supported = match cfg_id {
            config_id::COMMUTING_IMMERSE => self.has_function(1009),
            config_id::SMART_DENOISE => self.has_function(1008),
            config_id::AUTO_NOISE => self.supports_auto_noise(),
            config_id::PERSONALIZED_ANC => self.has_function(3012),
            config_id::VIRTUAL_SURROUND => self.has_function(2001),
            config_id::SPATIAL_AUDIO | config_id::SPATIAL_AUDIO_CONFIG => self.has_function(2002),
            config_id::EQ_PRESET => self.has_function(2006) || self.has_function(2016),
            config_id::CUSTOM_EQ => {
                let has_eq_func = self.has_function(2006) || self.has_function(2016);
                if !has_eq_func {
                    false
                } else if fw_version.is_some() {
                    match self.resolve_eq_presets(fw_version) {
                        SoundEffectResolution::Presets(p) => p.contains(&EqPreset::Personalized),
                        SoundEffectResolution::BlockedByFirmware => false,
                        SoundEffectResolution::Unspecified => true,
                    }
                } else {
                    // When firmware is unknown yet, allow Custom EQ if either the base presets
                    // or any valid OTA override enables `Personalized` (so initial probing doesn't
                    // skip `0x0037` before `FIRMWARE_VERSIONS` is read).
                    self.eq_presets(None)
                        .is_none_or(|p| p.contains(&EqPreset::Personalized))
                        || self.ota_enables_personalized_eq()
                }
            }
            config_id::GESTURE_REMAP => [
                4001u32, 4002, 4003, 4004, 4005, 4006, 4011, 4012, 4013, 4014, 4018,
            ]
            .into_iter()
            .any(|fid| self.has_function(fid)),
            config_id::GESTURE_NOISE_CYCLE => self.supports_gesture_noise_cycle(),
            config_id::NOTIFICATION_SOUND => {
                // APK `SpatialAudioActivity.initView()` requires `has(2007)` and
                // `CheckUpdateUtil.isL71Ota4(fw)` (`fw >= 2.5.6.4`, applied across all models);
                // allow when `fw_version` is unknown yet so initial probing does not skip `0x003A`.
                self.has_function(2007)
                    && fw_version.is_none_or(|fw| fw >= FirmwareVersion::new(2, 5, 6, 4))
            }
            config_id::ADAPTIVE_SENSE => self.has_function(2008),
            config_id::SCENE_RENDERING => self.has_function(2009),
            config_id::ADAPTIVE_VOLUME => self.has_function(2017),
            config_id::ENHANCED_SOUND => self.has_function(2019),
            config_id::DOLBY_AUDIO_SPATIAL_MODE => self.spatial_audio_modes().len() > 1,
            config_id::NOTIFICATION_VOLUME => self.supports_notification_volume(fw_version),
            config_id::VOICE_DETECTION => self.has_function(3001),
            config_id::DUAL_CONNECTION => self.has_function(3004),
            config_id::AUTO_ANSWER_PHONE => self.has_function(3008),
            config_id::LOW_LATENCY => self.has_function(3011),
            config_id::FIT_TEST_CONTROL => self.has_function(3003),
            config_id::EAR_FIT_TEST => self.has_function(3013),
            _ => return None,
        };
        Some(supported)
    }

    fn ota_enables_personalized_eq(&self) -> bool {
        for parsed in self.func_extras_by_priority::<SoundEffectExtra>(&[2006, 2016]) {
            let mut has_any_valid_ota = false;
            for ota in &parsed.ota_sound_effect {
                if FirmwareVersion::parse_dotted(&ota.fw_version).is_some() {
                    let presets: Vec<EqPreset> = ota
                        .effects
                        .iter()
                        .copied()
                        .filter_map(EqPreset::from_u8)
                        .collect();
                    if !presets.is_empty() {
                        has_any_valid_ota = true;
                        if presets.contains(&EqPreset::Personalized) {
                            return true;
                        }
                    }
                }
            }
            // Match `eq_presets()` precedence: once a usable 2006/2016 entry is found,
            // do not fall through to a lower-precedence 2016 entry.
            if has_any_valid_ota
                || matches!(
                    Self::base_sound_effect_presets(&parsed, None),
                    SoundEffectResolution::Presets(_)
                )
            {
                return false;
            }
        }
        false
    }

    /// Returns supported spatial audio modes from `func_id 2020` `extra_data.mode`.
    /// Matches APK `SpatialAudioVM.isShowAudioMode()`.
    pub fn spatial_audio_modes(&self) -> Vec<SpatialAudioMode> {
        // APK `SpatialAudioVM.isShowAudioMode`: missing/invalid `extra_data` returns empty (`false`).
        self.func_extras::<AudioModeExtra>(&[2020])
            .map(|p| {
                p.mode
                    .into_iter()
                    .filter_map(|m| match m {
                        0 => Some(SpatialAudioMode::Xiaomi),
                        1 => Some(SpatialAudioMode::Dolby),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .find(|modes| !modes.is_empty())
            .unwrap_or_default()
    }

    /// Matches APK `FunctionVersionUtilKt.isShowByVersion(2021)` (`fwVer` in `extra_data`).
    /// When `fw_version` is `None` (initial probe before `FIRMWARE_VERSIONS` is read), allows
    /// probing `0x00A1` as long as `func_id 2021` is present and `fwVer` (if any) is valid.
    fn supports_notification_volume(&self, fw_version: Option<FirmwareVersion>) -> bool {
        for f in self.func_list.iter().filter(|f| f.func_id == 2021) {
            let Some(raw) = f
                .extra_data
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return true;
            };
            let Some(parsed) = Self::parse_extra_json::<FwVerExtra>(raw) else {
                continue;
            };
            match parsed.fw_ver.as_deref().map(str::trim) {
                None | Some("") => return true,
                Some(req_str) => {
                    let Some(req) = FirmwareVersion::parse_dotted(req_str) else {
                        return false;
                    };
                    return fw_version.is_none_or(|fw| fw >= req);
                }
            }
        }
        false
    }

    /// Matches APK `GestureControlLongPressViewModel.hasShowNoiseSelectUi` (`4003` `noise_ctrl.len() > 2`).
    fn supports_gesture_noise_cycle(&self) -> bool {
        self.func_extras::<GestureActionExtra>(&[4003])
            .any(|p| p.noise_ctrl.len() > 2)
    }

    /// Matches APK `DeviceVidPidTypeUtilsKt.isL71` (Xiaomi Buds 4 Pro: `0x2717` / `0x5035|0x503B`).
    pub fn is_l71(&self) -> bool {
        self.vid_u16() == Some(0x2717) && matches!(self.pid_u16(), Some(0x5035 | 0x503B))
    }

    /// Matches APK `DeviceVidPidTypeUtilsKt.isO74` (`0x2717` / `0x50B8|0x50D7`).
    pub fn is_o74(&self) -> bool {
        self.vid_u16() == Some(0x2717) && matches!(self.pid_u16(), Some(0x50B8 | 0x50D7))
    }

    /// Per APK `SoundEffectActivity$initListener$5`, only L71 disables EQ when Spatial Audio is on.
    pub fn spatial_blocks_eq(&self) -> bool {
        self.is_l71()
    }

    /// Matches APK `SpatialAudioVM.isNotSupport96K()`:
    /// `isN75() || isO71() || func_id_2002.extra_data.isNotSupportAptxAdaptive96k == true`.
    pub fn spatial_blocked_by_96k(&self) -> bool {
        if self.vid_u16() == Some(0x2717)
            && matches!(
                self.pid_u16(),
                Some(0x5081 | 0x5082 | 0x50AB | 0x50AC | 0x50AD | 0x50B4)
            )
        {
            return true;
        }
        self.func_extras::<SpatialAudioExtra>(&[2002])
            .any(|p| p.is_not_support_aptx_adaptive_96k == Some(true))
    }

    /// Matches APK `NoiseReductionVM.noWearSettingNoise` / `oneEarSettingNoise`.
    pub fn noise_wear_requirement(
        &self,
        fw_version: Option<FirmwareVersion>,
    ) -> NoiseWearRequirement {
        let vid = self.vid_u16();
        let pid = self.pid_u16();
        let anc_wear_type = self
            .func_extras::<NoiseExtra>(&[1001, 1002, 1003, 1004, 1005, 1006, 1007])
            .find_map(|p| p.anc_wear_type);
        // noWearSettingNoise: N76 (506C/506D), N76G (506F), K73 (5025/502D), K75 (5026/502B), or ancWearType == 1
        if anc_wear_type == Some(1)
            || (vid == Some(0x2717)
                && matches!(
                    pid,
                    Some(0x506C | 0x506D | 0x506F | 0x5025 | 0x502D | 0x5026 | 0x502B)
                ))
        {
            return NoiseWearRequirement::None;
        }
        // oneEarSettingNoise: M75A (5044/5045), N77 (506A/5075/5087), N77Ip (506B), L71+OTA4 (fw >= 2.5.6.4), or ancWearType == 2
        let is_l71_ota4 = self.spatial_blocks_eq()
            && fw_version.is_some_and(|fw| fw >= FirmwareVersion::new(2, 5, 6, 4));
        if anc_wear_type == Some(2)
            || is_l71_ota4
            || (vid == Some(0x2717)
                && matches!(
                    pid,
                    Some(0x5044 | 0x5045 | 0x506A | 0x506B | 0x5075 | 0x5087)
                ))
        {
            return NoiseWearRequirement::OneEar;
        }
        NoiseWearRequirement::BothEars
    }

    /// Matches APK `NoiseReductionVM.isAutoNoiseForOldStyle()` (`L76`, `L77`, `K73`, `K73a`, `L77s`):
    /// toggles Adaptive ANC via `0x0B` level `3` (on) / off-level (`2` or `5`) instead of `0x0025`.
    pub fn uses_legacy_adaptive_anc(&self) -> bool {
        matches!(
            (self.vid_u16(), self.pid_u16()),
            (Some(0x5A4D), Some(0xEA0E..=0xEA10))
                | (
                    Some(0x2717),
                    Some(0x5034 | 0x5037 | 0x5038 | 0x505D | 0x5025 | 0x502D)
                )
        )
    }

    /// Wire level sent on `0x0B` (`NOISE_LEVEL`) when turning legacy Adaptive ANC off.
    /// Matches APK `NoiseReductionVM.setAutoNoise()`: `2` when `func_id 1002` is present, else `5`.
    pub fn legacy_adaptive_anc_off_level(&self) -> u8 {
        if self.has_function(1002) { 2 } else { 5 }
    }

    /// Returns the cloud-declared `click_action` codes for `gesture` if present in `func_list`.
    /// Bone-conduction MFB IDs per APK `GestureBoneConductionVM`:
    /// `4018` = Single-tap, `4012` = Double-tap, `4013` = Triple-tap, `4014` = Long-press.
    pub fn gesture_allowed_actions(&self, gesture: GestureType) -> Option<Vec<u8>> {
        let func_ids: &[u32] = match gesture {
            GestureType::SingleTap => &[4006, 4018],
            GestureType::DoubleTap => &[4001, 4004, 4012],
            GestureType::TripleTap => &[4002, 4005, 4013],
            GestureType::LongPress => &[4003, 4014],
            GestureType::Swipe => &[4011],
        };
        self.func_extras_by_priority::<GestureActionExtra>(func_ids)
            .map(|p| p.click_action)
            .find(|actions| !actions.is_empty())
    }
}

fn normalize_product_name(raw: &str) -> String {
    raw.replace('\u{00A0}', " ").trim().to_string()
}

fn parse_hex_u16(raw: &str) -> Option<u16> {
    let s = raw.trim();
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u16::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xiaomi_product_list_and_resolves_color_model_and_capabilities() {
        let json = r#"{
            "code": 0,
            "msg": "ok",
            "result": {
                "last_modify_time": 1734500000,
                "tw_product_list": [
                    {
                        "vid": "2717",
                        "pid": "50E5",
                        "model": "P76",
                        "name": "Redmi Buds 8 Pro",
                        "extra_info": {
                            "sale_model": "M2549E1",
                            "default_color": 1
                        },
                        "func_list": [
                            { "func_id": 1008, "group_id": 1 },
                            { "func_id": 1009, "group_id": 1 },
                            { "func_id": 2002, "group_id": 4 },
                            { "func_id": 2020, "group_id": 4 },
                            { "func_id": 2021, "group_id": 4, "extra_data": "{}" },
                            { "func_id": 3004, "group_id": 3 },
                            { "func_id": 4003, "group_id": 2, "extra_data": "{\"click_action\":[6,0,8]}" }
                        ],
                        "icon_static": [
                            { "color": 1, "icon_url": "https://cdn.example/p76_white.png" },
                            { "color": 2, "icon_url": "https://cdn.example/p76_black.png" }
                        ]
                    }
                ]
            }
        }"#;

        let env: ProductListEnvelope = serde_json::from_str(json).expect("valid envelope");
        assert!(env.is_success());
        let mut catalog = ProductCatalog::default();
        catalog.merge_resp(env.result.expect("result present"));

        let dev = catalog.find_by_vid_pid(0x2717, 0x50E5).expect("P76 found");
        assert_eq!(dev.sales_model(), Some("M2549E1"));
        assert_eq!(
            dev.icon_url_for_color(Some(2)),
            Some("https://cdn.example/p76_black.png")
        );
        assert_eq!(
            dev.icon_url_for_color(Some(99)),
            Some("https://cdn.example/p76_white.png")
        );
        assert_eq!(dev.allows_config(config_id::SMART_DENOISE), Some(true));
        assert_eq!(
            dev.allows_config(config_id::NOTIFICATION_VOLUME),
            Some(true)
        );
        assert_eq!(dev.allows_config(config_id::LOW_LATENCY), Some(false));
        assert_eq!(
            dev.gesture_allowed_actions(GestureType::LongPress),
            Some(vec![6, 0, 8])
        );
        assert_eq!(dev.supports_head_tracking(), Some(false));
        assert_eq!(dev.supports_wear_detection(), Some(false));
        assert_eq!(dev.allows_config(config_id::EQ_PRESET), Some(false));
    }

    #[test]
    fn repairs_full_width_comma_and_dedups_missing_vid_pid_entries() {
        let dev = CloudDeviceInfo {
            model: "M2132E1".into(),
            name: "Xiaomi Buds 4 Pro".into(),
            func_list: vec![
                DeviceFunction {
                    func_id: 2004,
                    group_id: 4,
                    extra_data: None,
                },
                DeviceFunction {
                    func_id: 2016,
                    group_id: 4,
                    extra_data: None,
                },
                DeviceFunction {
                    func_id: 3002,
                    group_id: 3,
                    extra_data: None,
                },
                DeviceFunction {
                    func_id: 4003,
                    group_id: 2,
                    extra_data: Some("{\"click_action\":[6\u{FF0C}0\u{FF0C}8]}".into()),
                },
            ],
            ..CloudDeviceInfo::default()
        };
        assert_eq!(dev.supports_head_tracking(), Some(true));
        assert_eq!(dev.supports_wear_detection(), Some(true));
        assert_eq!(dev.allows_config(config_id::EQ_PRESET), Some(true));
        assert_eq!(
            dev.gesture_allowed_actions(GestureType::LongPress),
            Some(vec![6, 0, 8])
        );

        let mut catalog = ProductCatalog::default();
        catalog.merge_resp(ProductListResp {
            last_modify_time: 1,
            tw_product_list: vec![dev.clone()],
        });
        catalog.merge_resp(ProductListResp {
            last_modify_time: 2,
            tw_product_list: vec![dev],
        });
        assert_eq!(catalog.products.len(), 1);
    }

    #[test]
    fn auto_noise_gate_respects_noise_extra_auto_field() {
        let with_null_auto: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"Test","func_list":[{"func_id":1006,"extra_data":"{\"auto\":null}"}]}"#,
        )
        .unwrap();
        assert!(!with_null_auto.supports_auto_noise());
        assert_eq!(
            with_null_auto.allows_config(config_id::AUTO_NOISE),
            Some(false)
        );

        let with_auto_obj: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"Test","func_list":[{"func_id":1006,"extra_data":"{\"auto\":{\"mode\":1}}"}]}"#,
        )
        .unwrap();
        assert!(with_auto_obj.supports_auto_noise());
        assert_eq!(
            with_auto_obj.allows_config(config_id::AUTO_NOISE),
            Some(true)
        );

        let without_extra: CloudDeviceInfo =
            serde_json::from_str(r#"{"name":"Test","func_list":[{"func_id":1003}]}"#).unwrap();
        assert!(without_extra.supports_auto_noise());
    }

    #[test]
    fn parses_real_xiaomi_catalog_noise_eq_and_scene_extras() {
        // 20-level slider + 3-level transparency + 5-preset EQ + 5 scenes (e.g. REDMI Buds 8 Pro)
        let slider_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"REDMI Buds 8 Pro","func_list":[
                {"func_id":1002,"extra_data":"{\"tws_gear\":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19],\"anc_wear_type\":2}"},
                {"func_id":1005,"extra_data":"{\"tws_gear\":[0,1,2]}"},
                {"func_id":2009,"extra_data":"{\"sound_render\":{\"scenes\":[1,2,3,4,5]}}"},
                {"func_id":2016,"extra_data":"{\"sound_effect\":{\"effects\":[0,5,6,1,10]}}"}
            ]}"#,
        )
        .unwrap();
        assert!(!slider_dev.supports_auto_noise());
        assert_eq!(
            slider_dev.anc_depth_control(),
            Some(Some(AncDepthControl::Slider((0..20).collect())))
        );
        assert_eq!(
            slider_dev.transparency_levels(),
            Some(vec![
                (0, "Regular".to_string()),
                (1, "Enhance voice".to_string()),
                (2, "Enhance ambient sound".to_string()),
            ])
        );
        assert_eq!(
            slider_dev.eq_presets(None),
            Some(vec![
                EqPreset::Balanced,
                EqPreset::BassBoost,
                EqPreset::TrebleBoost,
                EqPreset::Vocal,
                EqPreset::Personalized,
            ])
        );
        assert_eq!(slider_dev.allows_config(config_id::CUSTOM_EQ), Some(true));
        assert_eq!(
            slider_dev.supported_scenes(),
            Some(vec![
                SoundScene::Standard,
                SoundScene::Music,
                SoundScene::Video,
                SoundScene::Game,
                SoundScene::Audiobook,
            ])
        );

        // Adaptive ANC (auto_fit: 1), discrete gears, and OTA EQ preset override
        let ota_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"Xiaomi\u00a0Buds\u00a05","func_list":[
                {"func_id":1002,"extra_data":"{\"auto_fit\":1,\"tws_gear\":[0,2]}"},
                {"func_id":2016,"extra_data":"{\"sound_effect\":{\"effects\":[0,1,6]},\"ota_sound_effect\":[{\"fw_version\":\"3.0.7.6\",\"effects\":[14,1,6,10]}]}"}
            ]}"#,
        )
        .unwrap();
        assert!(ota_dev.supports_auto_noise());
        assert_eq!(
            ota_dev.anc_depth_control(),
            Some(Some(AncDepthControl::Discrete(vec![
                (0, "Balanced".to_string()),
                (2, "Deep".to_string()),
            ])))
        );
        assert_eq!(
            ota_dev.eq_presets(Some(FirmwareVersion::parse_dotted("3.0.7.5").unwrap())),
            Some(vec![
                EqPreset::Balanced,
                EqPreset::Vocal,
                EqPreset::TrebleBoost
            ])
        );
        assert_eq!(
            ota_dev.eq_presets(Some(FirmwareVersion::parse_dotted("3.0.7.6").unwrap())),
            Some(vec![
                EqPreset::Harman,
                EqPreset::Vocal,
                EqPreset::TrebleBoost,
                EqPreset::Personalized,
            ])
        );
        assert_eq!(ota_dev.allows_config(config_id::CUSTOM_EQ), Some(true));
        assert_eq!(
            ota_dev.allows_config_for_fw(
                config_id::CUSTOM_EQ,
                Some(FirmwareVersion::parse_dotted("3.0.7.5").unwrap())
            ),
            Some(false)
        );
        assert_eq!(
            ota_dev.allows_config_for_fw(
                config_id::CUSTOM_EQ,
                Some(FirmwareVersion::parse_dotted("3.0.7.6").unwrap())
            ),
            Some(true)
        );

        // Single-gear ANC (no depth selector) and no Custom EQ
        let lite_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"Lite","func_list":[
                {"func_id":1002,"extra_data":"{\"tws_gear\":[0]}"},
                {"func_id":2006,"extra_data":"{\"sound_effect\":[0,6,5,1]}"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(lite_dev.anc_depth_control(), Some(None));
        assert_eq!(lite_dev.allows_config(config_id::CUSTOM_EQ), Some(false));
    }

    #[test]
    fn malformed_ota_and_auto_noise_truthiness() {
        // Malformed/empty ota_sound_effect.fw_version must not override base sound_effect.
        let malformed_ota_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"BadOta","func_list":[
                {"func_id":1002,"extra_data":"{\"auto\":false,\"tws_gear\":[0,2]}"},
                {"func_id":2016,"extra_data":"{\"sound_effect\":{\"effects\":[0,1]},\"ota_sound_effect\":[{\"fw_version\":\"\",\"effects\":[14,10]},{\"fw_version\":\"bad\",\"effects\":[14]}]}"}
            ]}"#,
        )
        .unwrap();
        assert!(!malformed_ota_dev.supports_auto_noise());
        assert_eq!(
            malformed_ota_dev.eq_presets(Some(FirmwareVersion::parse_dotted("1.0.0.0").unwrap())),
            Some(vec![EqPreset::Balanced, EqPreset::Vocal])
        );

        let auto_zero_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"AutoZero","func_list":[{"func_id":1002,"extra_data":"{\"auto\":0}"}]}"#,
        )
        .unwrap();
        assert!(!auto_zero_dev.supports_auto_noise());

        let auto_obj_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"AutoObj","func_list":[{"func_id":1002,"extra_data":"{\"auto\":{\"support\":1}}"}]}"#,
        )
        .unwrap();
        assert!(auto_obj_dev.supports_auto_noise());

        let malformed_extra_dev: CloudDeviceInfo = serde_json::from_str(
            r#"{"name":"BadExtra","func_list":[{"func_id":1003,"extra_data":"{not-valid-json"}]}"#,
        )
        .unwrap();
        assert!(malformed_extra_dev.supports_auto_noise());
    }

    #[test]
    fn catalog_null_fields_deserialize_cleanly() {
        let json = r#"{
            "vid": "0x038F",
            "pid": "0x1234",
            "name": "Test Buds",
            "func_list": [
                {
                    "func_id": 2016,
                    "group_id": 2,
                    "extra_data": "{\"sound_effect\":[0,1,2],\"ota_sound_effect\":null}"
                }
            ],
            "icon_static": null
        }"#;
        let info: CloudDeviceInfo = serde_json::from_str(json).unwrap();
        let presets = info.eq_presets(None).unwrap();
        assert_eq!(presets.len(), 3);
        assert!(presets.contains(&EqPreset::Rock));
        assert!(!presets.contains(&EqPreset::Personalized));
        assert_eq!(
            info.allows_config_for_fw(config_id::CUSTOM_EQ, None),
            Some(false)
        );
    }

    #[test]
    fn catalog_duplicate_func_id_skips_empty_extra_data() {
        let info = CloudDeviceInfo {
            func_list: vec![
                DeviceFunction {
                    func_id: 2009,
                    group_id: 2,
                    extra_data: None,
                },
                DeviceFunction {
                    func_id: 2009,
                    group_id: 2,
                    extra_data: Some(r#"{"sound_render":{"scenes":[1,2]}}"#.into()),
                },
            ],
            ..Default::default()
        };
        let scenes = info.supported_scenes().unwrap();
        assert_eq!(scenes, vec![SoundScene::Standard, SoundScene::Music]);
    }

    #[test]
    fn bone_conduction_gesture_func_ids_match_apk() {
        let dev = CloudDeviceInfo {
            vid: "2717".to_string(),
            pid: "50f0".to_string(),
            func_list: vec![
                DeviceFunction {
                    func_id: 4018,
                    group_id: 0,
                    extra_data: Some(r#"{"click_action":[1]}"#.to_string()),
                },
                DeviceFunction {
                    func_id: 4012,
                    group_id: 0,
                    extra_data: Some(r#"{"click_action":[2]}"#.to_string()),
                },
                DeviceFunction {
                    func_id: 4013,
                    group_id: 0,
                    extra_data: Some(r#"{"click_action":[3]}"#.to_string()),
                },
                DeviceFunction {
                    func_id: 4014,
                    group_id: 0,
                    extra_data: Some(r#"{"click_action":[4]}"#.to_string()),
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            dev.gesture_allowed_actions(GestureType::SingleTap),
            Some(vec![1])
        );
        assert_eq!(
            dev.gesture_allowed_actions(GestureType::DoubleTap),
            Some(vec![2])
        );
        assert_eq!(
            dev.gesture_allowed_actions(GestureType::TripleTap),
            Some(vec![3])
        );
        assert_eq!(
            dev.gesture_allowed_actions(GestureType::LongPress),
            Some(vec![4])
        );
    }

    #[test]
    fn model_capabilities_spatial_eq_96k_and_wear_match_apk() {
        let l71 = CloudDeviceInfo {
            vid: "2717".to_string(),
            pid: "503b".to_string(),
            ..Default::default()
        };
        assert!(l71.spatial_blocks_eq());
        assert!(!l71.spatial_blocked_by_96k());
        assert_eq!(
            l71.noise_wear_requirement(Some(FirmwareVersion::new(2, 5, 6, 4))),
            NoiseWearRequirement::OneEar
        );
        assert_eq!(
            l71.noise_wear_requirement(Some(FirmwareVersion::new(2, 5, 6, 3))),
            NoiseWearRequirement::BothEars
        );

        let n75 = CloudDeviceInfo {
            vid: "2717".to_string(),
            pid: "5082".to_string(),
            ..Default::default()
        };
        assert!(!n75.spatial_blocks_eq());
        assert!(n75.spatial_blocked_by_96k());

        let n76 = CloudDeviceInfo {
            vid: "2717".to_string(),
            pid: "506d".to_string(),
            ..Default::default()
        };
        assert_eq!(n76.noise_wear_requirement(None), NoiseWearRequirement::None);

        let l77 = CloudDeviceInfo {
            vid: "2717".to_string(),
            pid: "5034".to_string(),
            ..Default::default()
        };
        assert!(l77.uses_legacy_adaptive_anc());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn catalog_apk_schema_and_gating_parity() {
        // anc_wear_type + ota_tws_gear / gears + 2006-over-2016 + 2020 + 2021 + 2007 + 4003
        let json = r#"{
            "product_id": "2717:509e",
            "product_name": "Test Buds",
            "func_list": [
                {
                    "func_id": 1004,
                    "extra_data": "{\"anc_wear_type\":1,\"tws_gear\":[0,1],\"ota_tws_gear\":[{\"fw_version\":\"2.0.0.0\",\"gears\":[0,1,2]}]}"
                },
                {
                    "func_id": 2002,
                    "extra_data": "{\"isNotSupportAptxAdaptive96k\":true}"
                },
                {
                    "func_id": 2006,
                    "extra_data": "{\"sound_effect\":[0,1],\"ota_sound_effect\":[{\"fw_version\":\"1.0.0.0\",\"effects\":[0,2]},{\"fw_version\":\"2.0.0.0\",\"effects\":[0,4,10]}]}"
                },
                {
                    "func_id": 2016,
                    "extra_data": "{\"sound_effect\":[14,15]}"
                },
                {
                    "func_id": 2007,
                    "extra_data": ""
                },
                {
                    "func_id": 2020,
                    "extra_data": "{\"mode\":[0,1]}"
                },
                {
                    "func_id": 2021,
                    "extra_data": "{\"fwVer\":\"2.1.0.0\"}"
                },
                {
                    "func_id": 4003,
                    "extra_data": "{\"noise_ctrl\":[1,3]}"
                }
            ]
        }"#;
        let dev: CloudDeviceInfo = serde_json::from_str(json).unwrap();
        // anc_wear_type == 1 -> NoiseWearRequirement::None
        assert_eq!(dev.noise_wear_requirement(None), NoiseWearRequirement::None);
        // ota_tws_gear / gears override for fw >= 2.0.0.0
        assert_eq!(
            dev.transparency_levels_for_fw(Some(FirmwareVersion::new(1, 0, 0, 0)))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            dev.transparency_levels_for_fw(Some(FirmwareVersion::new(2, 0, 0, 0)))
                .unwrap()
                .len(),
            3
        );
        // 2006 takes precedence over 2016, and last matching ota_sound_effect wins
        let presets = dev.eq_presets(Some(FirmwareVersion::new(2, 5, 0, 0)));
        assert_eq!(
            presets,
            Some(vec![
                EqPreset::Balanced,
                EqPreset::Pop,
                EqPreset::Personalized
            ])
        );
        // 2002 isNotSupportAptxAdaptive96k
        assert!(dev.spatial_blocked_by_96k());
        // 2007 requires fw >= 2.5.6.4 across all models (APK `CheckUpdateUtil.isL71Ota4(fw)`)
        assert_eq!(
            dev.allows_config_for_fw(config_id::NOTIFICATION_SOUND, None),
            Some(true)
        );
        assert_eq!(
            dev.allows_config_for_fw(
                config_id::NOTIFICATION_SOUND,
                Some(FirmwareVersion::new(2, 5, 6, 3))
            ),
            Some(false)
        );
        assert_eq!(
            dev.allows_config_for_fw(
                config_id::NOTIFICATION_SOUND,
                Some(FirmwareVersion::new(2, 5, 6, 4))
            ),
            Some(true)
        );
        // L71 suppresses ANC depth control
        let mut l71 = dev.clone();
        l71.vid = "2717".to_string();
        l71.pid = "503b".to_string();
        assert_eq!(l71.anc_depth_control(), Some(None));
        // 2020 mode.len() > 1
        assert_eq!(
            dev.spatial_audio_modes(),
            vec![SpatialAudioMode::Xiaomi, SpatialAudioMode::Dolby]
        );
        assert_eq!(
            dev.allows_config(config_id::DOLBY_AUDIO_SPATIAL_MODE),
            Some(true)
        );
        // Transparency supported when 1004 has gears; legacy off-level is 5 without 1002
        assert_eq!(dev.supports_transparency(None), Some(true));
        assert_eq!(dev.legacy_adaptive_anc_off_level(), 5);
        // 2021 fwVer gate: true when fw is None (so initial probe reads 0x00A1), false below 2.1.0.0, true at >= 2.1.0.0
        assert_eq!(
            dev.allows_config_for_fw(config_id::NOTIFICATION_VOLUME, None),
            Some(true)
        );
        assert_eq!(
            dev.allows_config_for_fw(
                config_id::NOTIFICATION_VOLUME,
                Some(FirmwareVersion::new(2, 0, 9, 9))
            ),
            Some(false)
        );
        assert_eq!(
            dev.allows_config_for_fw(
                config_id::NOTIFICATION_VOLUME,
                Some(FirmwareVersion::new(2, 1, 0, 0))
            ),
            Some(true)
        );
        // 4003 noise_ctrl len == 2 -> false (APK requires > 2)
        assert_eq!(
            dev.allows_config(config_id::GESTURE_NOISE_CYCLE),
            Some(false)
        );
    }

    #[test]
    fn noise_wear_1006_1007_duplicate_4003_and_fw_gated_custom_eq() {
        // Regressions for B13, B14, and B29
        let dev = CloudDeviceInfo {
            model: "test.model".into(),
            vid: "2717".into(),
            pid: "50FF".into(),
            func_list: vec![
                DeviceFunction {
                    func_id: 1006,
                    group_id: 0,
                    extra_data: Some(r#"{"anc_wear_type":1}"#.into()),
                },
                DeviceFunction {
                    func_id: 2016,
                    group_id: 0,
                    extra_data: Some(
                        r#"{"sound_effect":{"fw_version":"3.0.0.0","effects":[0,1,10]}}"#.into(),
                    ),
                },
                DeviceFunction {
                    func_id: 4003,
                    group_id: 0,
                    extra_data: Some(r#"{"noise_ctrl":[0,1]}"#.into()),
                },
                DeviceFunction {
                    func_id: 4003,
                    group_id: 0,
                    extra_data: Some(r#"{"noise_ctrl":[0,1,2]}"#.into()),
                },
            ],
            ..Default::default()
        };

        // B13: 1006 anc_wear_type=1 -> None (no wear requirement)
        assert_eq!(dev.noise_wear_requirement(None), NoiseWearRequirement::None);
        // B14: fw < 3.0.0.0 must NOT allow CUSTOM_EQ
        assert_eq!(
            dev.allows_config_for_fw(config_id::CUSTOM_EQ, Some(FirmwareVersion::new(2, 0, 0, 0))),
            Some(false)
        );
        assert_eq!(
            dev.allows_config_for_fw(config_id::CUSTOM_EQ, Some(FirmwareVersion::new(3, 0, 0, 0))),
            Some(true)
        );
        // B29: second 4003 entry has 3 noise_ctrl modes -> true
        assert_eq!(
            dev.allows_config(config_id::GESTURE_NOISE_CYCLE),
            Some(true)
        );
    }

    #[test]
    fn find_by_name_nbsp_and_empty_func_list() {
        let mut catalog = ProductCatalog::default();
        catalog.products.push(CloudDeviceInfo {
            name: "Redmi Buds 8 Pro".into(),
            vid: "2717".into(),
            pid: "50E3".into(),
            ..Default::default()
        });
        assert!(catalog.find_by_name("").is_none());
        assert!(catalog.find_by_name("Redmi\u{00A0}Buds 8 Pro").is_some());
        assert_eq!(
            catalog.products[0].allows_config_for_fw(config_id::CUSTOM_EQ, None),
            None
        );
    }

    #[test]
    fn no_trans_legacy_off_level_o74_and_personalized_anc_gates() {
        let no_trans_dev = CloudDeviceInfo {
            vid: "2717".into(),
            pid: "50B8".into(),
            func_list: vec![
                DeviceFunction {
                    func_id: 1002,
                    group_id: 0,
                    extra_data: None,
                },
                DeviceFunction {
                    func_id: 3012,
                    group_id: 0,
                    extra_data: None,
                },
            ],
            ..Default::default()
        };
        assert!(no_trans_dev.is_o74());
        assert_eq!(no_trans_dev.supports_transparency(None), Some(false));
        assert_eq!(no_trans_dev.legacy_adaptive_anc_off_level(), 2);
        // APK gates Personalized ANC switch visibility on 3012 alone;
        // the ear-canal fit-test dialog is gated separately on 3013.
        assert_eq!(
            no_trans_dev.allows_config(config_id::PERSONALIZED_ANC),
            Some(true)
        );
        assert_eq!(
            no_trans_dev.allows_config(config_id::EAR_FIT_TEST),
            Some(false)
        );

        let mut with_3013 = no_trans_dev;
        with_3013.func_list.push(DeviceFunction {
            func_id: 3013,
            group_id: 0,
            extra_data: None,
        });
        assert_eq!(
            with_3013.allows_config(config_id::PERSONALIZED_ANC),
            Some(true)
        );
        assert_eq!(with_3013.allows_config(config_id::EAR_FIT_TEST), Some(true));
    }
}
