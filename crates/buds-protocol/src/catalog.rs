//! Xiaomi cloud product catalog (`product/get_product_list`) schema and capability overlay.
//!
//! Endpoint: `POST https://tws.wear.xiaomiwear.com/twswear/product/get_product_list`

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::commands::config_id;
use crate::models::{
    AncDepthControl, EqPreset, FirmwareVersion, FitTestKind, GestureType, SoundScene,
    anc_level_label, transparency_level_label,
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

#[derive(Debug, Clone, Default, Deserialize)]
struct GestureActionExtra {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    click_action: Vec<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NoiseExtra {
    #[serde(default)]
    auto_fit: Option<u8>,
    #[serde(default)]
    auto: Option<serde_json::Value>,
    #[serde(default)]
    tws_gear: Option<Vec<u8>>,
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
        if let Some(c) = color_type {
            let target = i32::from(c);
            if let Some(img) = self
                .icon_static
                .iter()
                .find(|i| i.color == target && !i.icon_url.trim().is_empty())
            {
                return Some(img.icon_url.trim());
            }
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
        for f in &self.func_list {
            if matches!(f.func_id, 1002 | 1003 | 1006 | 1007)
                && let Some(raw) = f.extra_data.as_deref()
                && !raw.trim().is_empty()
            {
                saw_extra = true;
                let repaired = raw.replace('\u{FF0C}', ",");
                if let Ok(parsed) = serde_json::from_str::<NoiseExtra>(&repaired) {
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
        for f in &self.func_list {
            if matches!(f.func_id, 1002 | 1003 | 1006 | 1007)
                && let Some(raw) = f.extra_data.as_deref()
            {
                let repaired = raw.replace('\u{FF0C}', ",");
                if let Ok(parsed) = serde_json::from_str::<NoiseExtra>(&repaired)
                    && let Some(gears) = parsed.tws_gear
                    && !gears.is_empty()
                {
                    return Some(gears);
                }
            }
        }
        None
    }

    /// Resolves ANC depth UI control from cloud `tws_gear` (`func_id` `1002`/`1003`/`1006`/`1007`).
    ///
    /// Matches the official Xiaomi Earbuds rule:
    /// - `>9` gears -> continuous slider
    /// - `2..=9` gears -> discrete buttons
    /// - `1` gear -> `Some(None)` (single fixed ANC level, no depth selector)
    /// - absent -> `None` (caller may fall back to standard 3-level buttons)
    pub fn anc_depth_control(&self) -> Option<Option<AncDepthControl>> {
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

    /// Resolves transparency mode options from cloud `tws_gear` on `func_id` `1004`/`1005`.
    pub fn transparency_levels(&self) -> Option<Vec<(u8, String)>> {
        for f in &self.func_list {
            if matches!(f.func_id, 1004 | 1005)
                && let Some(raw) = f.extra_data.as_deref()
            {
                let repaired = raw.replace('\u{FF0C}', ",");
                if let Ok(parsed) = serde_json::from_str::<NoiseExtra>(&repaired)
                    && let Some(gears) = parsed.tws_gear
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
        }
        None
    }

    /// Resolves EQ presets declared in `func_id` `2016`/`2006` `extra_data`, applying any
    /// qualifying `ota_sound_effect` override for `fw_version`.
    fn base_sound_effect_presets(
        parsed: &SoundEffectExtra,
        fw_version: Option<FirmwareVersion>,
    ) -> Option<Vec<EqPreset>> {
        let val = parsed.sound_effect.as_ref()?;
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
                return None;
            }
            entry.effects
        } else {
            Vec::new()
        };
        let presets: Vec<EqPreset> = ids.into_iter().filter_map(EqPreset::from_u8).collect();
        (!presets.is_empty()).then_some(presets)
    }

    pub fn eq_presets(&self, fw_version: Option<FirmwareVersion>) -> Option<Vec<EqPreset>> {
        for fid in [2016u32, 2006] {
            for raw in self
                .func_list
                .iter()
                .filter(|f| f.func_id == fid)
                .filter_map(|f| f.extra_data.as_deref())
            {
                let repaired = raw.replace('\u{FF0C}', ",");
                let Ok(parsed) = serde_json::from_str::<SoundEffectExtra>(&repaired) else {
                    continue;
                };

                let mut selected_presets: Option<Vec<EqPreset>> = None;
                if let Some(fw) = fw_version {
                    let mut best_fw: Option<FirmwareVersion> = None;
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
                        let better = match best_fw {
                            Some(prev) => fw >= req && req >= prev,
                            None => fw >= req,
                        };
                        if better {
                            best_fw = Some(req);
                            selected_presets = Some(presets);
                        }
                    }
                }

                if selected_presets.is_none() {
                    selected_presets = Self::base_sound_effect_presets(&parsed, fw_version);
                }

                if let Some(presets) = selected_presets {
                    return Some(presets);
                }
            }
        }
        None
    }

    /// Resolves supported Scene Rendering modes from `func_id` `2009` `sound_render.scenes`.
    pub fn supported_scenes(&self) -> Option<Vec<SoundScene>> {
        for raw in self
            .func_list
            .iter()
            .filter(|f| f.func_id == 2009)
            .filter_map(|f| f.extra_data.as_deref())
        {
            let repaired = raw.replace('\u{FF0C}', ",");
            let Ok(parsed) = serde_json::from_str::<SoundRenderExtra>(&repaired) else {
                continue;
            };
            let Some(render) = parsed.sound_render else {
                continue;
            };
            let scenes: Vec<SoundScene> = render
                .scenes
                .into_iter()
                .filter_map(SoundScene::from_u8)
                .collect();
            if !scenes.is_empty() {
                return Some(scenes);
            }
        }
        None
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
                    self.eq_presets(fw_version)
                        .is_none_or(|p| p.contains(&EqPreset::Personalized))
                } else {
                    // When firmware is unknown yet, allow Custom EQ if either the base presets
                    // or any valid OTA override enables `Personalized` (so initial probing doesn't
                    // skip `0x0037` before `FIRMWARE_VERSIONS` is read).
                    self.eq_presets(None)
                        .is_none_or(|p| p.contains(&EqPreset::Personalized))
                        || self.ota_enables_personalized_eq()
                }
            }
            config_id::NOTIFICATION_SOUND => self.has_function(2007),
            config_id::ADAPTIVE_SENSE => self.has_function(2008),
            config_id::SCENE_RENDERING => self.has_function(2009),
            config_id::ADAPTIVE_VOLUME => self.has_function(2017),
            config_id::ENHANCED_SOUND => self.has_function(2019),
            config_id::DOLBY_AUDIO_SPATIAL_MODE | config_id::DOLBY_AUDIO_IS_SUPPORTED => {
                self.has_function(2020)
            }
            config_id::NOTIFICATION_VOLUME => self.has_function(2021),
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
        for fid in [2016u32, 2006] {
            for raw in self
                .func_list
                .iter()
                .filter(|f| f.func_id == fid)
                .filter_map(|f| f.extra_data.as_deref())
            {
                let repaired = raw.replace('\u{FF0C}', ",");
                let Ok(parsed) = serde_json::from_str::<SoundEffectExtra>(&repaired) else {
                    continue;
                };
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
                // Match `eq_presets()` precedence: once a usable 2016/2006 entry is found,
                // do not fall through to a lower-precedence 2006 entry.
                if has_any_valid_ota || Self::base_sound_effect_presets(&parsed, None).is_some() {
                    return false;
                }
            }
        }
        false
    }

    /// Returns the cloud-declared `click_action` codes for `gesture` if present in `func_list`.
    pub fn gesture_allowed_actions(&self, gesture: GestureType) -> Option<Vec<u8>> {
        let func_ids: &[u32] = match gesture {
            GestureType::SingleTap => &[4006, 4012],
            GestureType::DoubleTap => &[4001, 4004, 4013],
            GestureType::TripleTap => &[4002, 4005, 4018],
            GestureType::LongPress => &[4003, 4014],
            GestureType::Swipe => &[4011],
        };
        for &fid in func_ids {
            for raw in self
                .func_list
                .iter()
                .filter(|f| f.func_id == fid)
                .filter_map(|f| f.extra_data.as_deref())
            {
                // Some Xiaomi catalog entries (e.g. Buds 4 Pro) contain a full-width comma `，` in JSON.
                let repaired = raw.replace('\u{FF0C}', ",");
                if let Ok(parsed) = serde_json::from_str::<GestureActionExtra>(&repaired)
                    && !parsed.click_action.is_empty()
                {
                    return Some(parsed.click_action);
                }
            }
        }
        None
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
                            { "func_id": 2021, "group_id": 4 },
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
}
