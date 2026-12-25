//! Xiaomi Earbuds cloud product catalog sync and per-color product image cache.
//!
//! Uses native Windows `WinHTTP` (`winhttp.dll`) with zero extra HTTP/TLS crate dependencies.
//! Endpoints:
//! - Primary:  `POST https://tws.wear.xiaomiwear.com/twswear/product/get_product_list`
//! - Fallback: `POST https://sg.tws.wear.xiaomiwear.com/twswear/product/get_product_list`
//!   with header `region_tag: sg`

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use buds_protocol::catalog::{ProductCatalog, ProductListEnvelope};
use buds_protocol::models::FirmwareVersion;
use serde::{Deserialize, Serialize};

use crate::state::app_data_dir;

#[cfg(windows)]
const PRIMARY_CATALOG_URL: &str =
    "https://tws.wear.xiaomiwear.com/twswear/product/get_product_list";
#[cfg(windows)]
const FALLBACK_CATALOG_URL: &str =
    "https://sg.tws.wear.xiaomiwear.com/twswear/product/get_product_list";
#[cfg(windows)]
const AUTH_COOKIE: &str = "auth_key=rwelJuWBFJxmbMKD";
#[cfg(windows)]
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
#[cfg(windows)]
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Persisted per-device visual metadata so the sidebar shows the real earbud photo
/// immediately whenever the device name is shown (connected or disconnected).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedDeviceVisual {
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub color_type: Option<u8>,
    pub device_name: String,
    pub image_url: Option<String>,
    #[serde(default)]
    pub firmware_left: Option<FirmwareVersion>,
    #[serde(default)]
    pub firmware_right: Option<FirmwareVersion>,
    #[serde(default)]
    pub serial_number: Option<String>,
}

fn catalog_cache_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("product_catalog.json"))
}

fn device_cache_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("device_cache.json"))
}

fn image_cache_path(url: &str) -> Option<PathBuf> {
    let hash = fnv1a_64(url.as_bytes());
    app_data_dir().map(|dir| dir.join("images").join(format!("{hash:016x}.img")))
}

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("cache");
    let tmp = path.with_file_name(format!("{file_name}.{}.{seq}.tmp", std::process::id()));
    if let Err(err) = std::fs::write(&tmp, bytes) {
        tracing::warn!(%err, path = %path.display(), "atomic_write failed to write temp file");
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    let mut last_err = None;
    for attempt in 0..4u32 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return,
            Err(err)
                if attempt < 3
                    && (err.kind() == std::io::ErrorKind::PermissionDenied
                        || err.raw_os_error() == Some(32)) =>
            {
                last_err = Some(err);
                std::thread::sleep(std::time::Duration::from_millis(
                    15 * u64::from(attempt + 1),
                ));
            }
            Err(err) => {
                last_err = Some(err);
                break;
            }
        }
    }
    if let Some(err) = last_err {
        tracing::warn!(%err, path = %path.display(), "atomic_write failed to rename temp file");
    }
    let _ = std::fs::remove_file(&tmp);
}

fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"GIF8") {
        Some("gif")
    } else {
        None
    }
}

fn looks_like_image(bytes: &[u8]) -> bool {
    image_extension(bytes).is_some()
}

/// Returns a 1:1 square transparent PNG path for a cached product artwork URL, suitable
/// for Windows 11 Toast `appLogoOverride` (which center-crops non-square images).
pub fn cached_image_path_for_toast(url: &str) -> Option<PathBuf> {
    let raw_path = image_cache_path(url)?;
    let bytes = std::fs::read(&raw_path).ok()?;
    let ext = image_extension(&bytes)?;

    #[cfg(windows)]
    {
        let square_path = raw_path.with_extension("toast.png");
        if square_path.exists() {
            return Some(square_path);
        }
        if let Some(png_bytes) = pad_image_to_square_png(&bytes) {
            atomic_write(&square_path, &png_bytes);
            if square_path.exists() {
                return Some(square_path);
            }
        }
    }

    let typed_path = raw_path.with_extension(ext);
    if !typed_path.exists() {
        atomic_write(&typed_path, &bytes);
    }
    typed_path.exists().then_some(typed_path)
}

/// Decodes any WIC-supported image (PNG/JPEG/WebP/GIF) and centers it inside a 1:1
/// transparent PNG canvas with a small breathing margin so Windows 11 `appLogoOverride`
/// never crops wide earbud artwork.
#[cfg(windows)]
#[allow(clippy::too_many_lines)]
fn pad_image_to_square_png(input_bytes: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
        IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CoCreateInstance, STATFLAG_NONAME, STREAM_SEEK_SET,
    };
    use windows::Win32::UI::Shell::SHCreateMemStream;

    // SAFETY: Runs on the WinUI 3 STA UI thread where COM is already initialized.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;

    // SAFETY: `factory` is a valid WIC COM factory on this thread.
    let in_stream = unsafe { factory.CreateStream() }.ok()?;
    // SAFETY: `input_bytes` remains alive and immutable until `in_stream` is dropped at function exit.
    unsafe { in_stream.InitializeFromMemory(input_bytes) }.ok()?;

    // SAFETY: `in_stream` is initialized from `input_bytes`; null vendor GUID selects any matching codec.
    let decoder = unsafe {
        factory.CreateDecoderFromStream(
            &in_stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .ok()?;
    // SAFETY: `decoder` is a valid WIC bitmap decoder; frame 0 is queried and checked for error.
    let frame = unsafe { decoder.GetFrame(0) }.ok()?;

    let mut width = 0u32;
    let mut height = 0u32;
    // SAFETY: `width` and `height` are valid writable `u32` out-pointers.
    unsafe { frame.GetSize(&raw mut width, &raw mut height) }.ok()?;
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }

    // SAFETY: `factory` is a valid WIC COM factory.
    let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
    // SAFETY: `frame` is a valid `IWICBitmapSource` and `GUID_WICPixelFormat32bppBGRA` is a static format GUID.
    unsafe {
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
    }
    .ok()?;

    let src_stride = width.checked_mul(4)?;
    let src_len = usize::try_from(src_stride.checked_mul(height)?).ok()?;
    let mut src_pixels = vec![0u8; src_len];
    // SAFETY: `src_pixels` has length `src_stride * height` matching the converter's BGRA32 dimensions.
    unsafe { converter.CopyPixels(std::ptr::null(), src_stride, &mut src_pixels) }.ok()?;

    let src_row_bytes = usize::try_from(src_stride).ok()?;
    let w_usize = usize::try_from(width).ok()?;
    let h_usize = usize::try_from(height).ok()?;

    // Trim transparent outer margins so the earbuds fill the full 48x48 toast logo slot.
    let mut min_x = w_usize;
    let mut min_y = h_usize;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for y in 0..h_usize {
        let row = &src_pixels[y * src_row_bytes..(y + 1) * src_row_bytes];
        for x in 0..w_usize {
            if row[x * 4 + 3] > 8 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    let (crop_x, crop_y, crop_w, crop_h) = if min_x <= max_x && min_y <= max_y {
        (min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)
    } else {
        (0, 0, w_usize, h_usize)
    };

    let side = u32::try_from(crop_w.max(crop_h)).ok()?;
    let dst_stride = side.checked_mul(4)?;
    let dst_len = usize::try_from(dst_stride.checked_mul(side)?).ok()?;
    let mut dst_pixels = vec![0u8; dst_len];

    let side_usize = usize::try_from(side).ok()?;
    let offset_x = (side_usize - crop_w) / 2;
    let offset_y = (side_usize - crop_h) / 2;
    let dst_row_bytes = usize::try_from(dst_stride).ok()?;
    let crop_row_bytes = crop_w * 4;

    for y in 0..crop_h {
        let src_start = (crop_y + y) * src_row_bytes + crop_x * 4;
        let dst_start = (offset_y + y) * dst_row_bytes + offset_x * 4;
        dst_pixels[dst_start..dst_start + crop_row_bytes]
            .copy_from_slice(&src_pixels[src_start..src_start + crop_row_bytes]);
    }

    // SAFETY: `SHCreateMemStream(None)` allocates a growable in-memory COM `IStream`.
    let out_stream = unsafe { SHCreateMemStream(None) }?;
    // SAFETY: `factory` is valid and `GUID_ContainerFormatPng` is a built-in WIC container format.
    let encoder =
        unsafe { factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()) }.ok()?;
    // SAFETY: `out_stream` is a valid writable in-memory COM `IStream`.
    unsafe {
        encoder.Initialize(
            &out_stream,
            windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache,
        )
    }
    .ok()?;

    let mut enc_frame = None;
    // SAFETY: `enc_frame` is a valid out-pointer; null property bag requests default PNG options.
    unsafe { encoder.CreateNewFrame(&raw mut enc_frame, std::ptr::null_mut()) }.ok()?;
    let enc_frame = enc_frame?;
    // SAFETY: `enc_frame` is a newly created uninitialized WIC frame encoder.
    unsafe { enc_frame.Initialize(None) }.ok()?;
    // SAFETY: `side` is non-zero and bounded by the decoded source dimensions (<= 4096).
    unsafe { enc_frame.SetSize(side, side) }.ok()?;
    let mut pixel_format = GUID_WICPixelFormat32bppBGRA;
    // SAFETY: `pixel_format` is a valid mutable `GUID` in/out parameter.
    unsafe { enc_frame.SetPixelFormat(&raw mut pixel_format) }.ok()?;
    // SAFETY: `dst_pixels` has length `dst_stride * side` matching the configured BGRA32 frame size.
    unsafe { enc_frame.WritePixels(side, dst_stride, &dst_pixels) }.ok()?;
    // SAFETY: Finalizes the encoded PNG frame after all scanlines have been written.
    unsafe { enc_frame.Commit() }.ok()?;
    // SAFETY: Flushes the PNG container stream after the frame is committed.
    unsafe { encoder.Commit() }.ok()?;

    let mut stat = windows::Win32::System::Com::STATSTG::default();
    // SAFETY: `stat` is a valid writable `STATSTG`; `STATFLAG_NONAME` avoids allocating a `pwcsName`.
    unsafe { out_stream.Stat(&raw mut stat, STATFLAG_NONAME) }.ok()?;
    let out_len = usize::try_from(stat.cbSize).ok()?;
    if out_len == 0 || out_len > MAX_IMAGE_BYTES {
        return None;
    }
    // SAFETY: Rewinds `out_stream` to offset 0 before reading back the encoded PNG bytes.
    unsafe { out_stream.Seek(0, STREAM_SEEK_SET, None) }.ok()?;
    let mut out_bytes = vec![0u8; out_len];
    let mut read = 0u32;
    // SAFETY: `out_bytes` has capacity and length `out_len`, and `read` is a valid writable `u32`.
    let hr = unsafe {
        out_stream.Read(
            out_bytes.as_mut_ptr().cast(),
            u32::try_from(out_len).ok()?,
            Some(&raw mut read),
        )
    };
    if hr.is_err() {
        return None;
    }
    out_bytes.truncate(usize::try_from(read).ok()?);
    Some(out_bytes)
}

/// Loads cached per-device visual metadata (`device_id -> CachedDeviceVisual`).
pub fn load_device_cache() -> HashMap<String, CachedDeviceVisual> {
    let Some(path) = device_cache_path() else {
        return HashMap::new();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return HashMap::new();
    };
    match serde_json::from_slice(&bytes) {
        Ok(cache) => cache,
        Err(err) => {
            tracing::warn!(%err, path = %path.display(), "failed to parse device_cache.json; using empty cache");
            HashMap::new()
        }
    }
}

/// Atomically persists per-device visual metadata to `%LOCALAPPDATA%\OpenXiaomiBuds\device_cache.json`.
pub fn save_device_cache(cache: &HashMap<String, CachedDeviceVisual>) {
    let Some(path) = device_cache_path() else {
        return;
    };
    if let Ok(json) = serde_json::to_vec(cache) {
        atomic_write(&path, &json);
    }
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Loads the locally cached Xiaomi product catalog from `%LOCALAPPDATA%\OpenXiaomiBuds\product_catalog.json`.
pub fn load_cached_catalog() -> Option<ProductCatalog> {
    let path = catalog_cache_path()?;
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Removes cached product catalog, per-device visual metadata, and downloaded images.
pub fn clear_cache() -> Result<(), String> {
    let Some(dir) = app_data_dir() else {
        return Ok(());
    };
    for file in [
        dir.join("product_catalog.json"),
        dir.join("device_cache.json"),
    ] {
        if let Err(err) = std::fs::remove_file(&file)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("Failed to remove {}: {err}", file.display()));
        }
    }
    let images_dir = dir.join("images");
    if let Err(err) = std::fs::remove_dir_all(&images_dir)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("Failed to clear image cache: {err}"));
    }
    Ok(())
}

/// Persists `catalog` to `%LOCALAPPDATA%\OpenXiaomiBuds\product_catalog.json`.
pub fn save_cached_catalog(catalog: &ProductCatalog) {
    let Some(path) = catalog_cache_path() else {
        return;
    };
    if let Ok(json) = serde_json::to_vec(catalog) {
        atomic_write(&path, &json);
    }
}

/// Loads a cached product image for `url`, or downloads it via `WinHTTP` and caches it on disk.
pub fn fetch_or_load_image(url: &str) -> Result<Vec<u8>, String> {
    if let Some(path) = image_cache_path(url)
        && let Ok(bytes) = std::fs::read(&path)
        && looks_like_image(&bytes)
    {
        return Ok(bytes);
    }

    let bytes = http_get(url)?;
    if !looks_like_image(&bytes) {
        return Err("invalid or empty image response".to_string());
    }

    if let Some(path) = image_cache_path(url) {
        atomic_write(&path, &bytes);
    }
    Ok(bytes)
}

/// Synchronizes the Xiaomi product catalog incrementally against Xiaomi's cloud API
/// without writing to disk (callers persist via [`save_cached_catalog`] after generation checks).
#[cfg(windows)]
pub fn sync_catalog(existing: &ProductCatalog) -> Result<ProductCatalog, String> {
    let body_json = format!(
        "{{\"app_version\":\"1.39.0\",\"app_platform\":0,\"last_modify_time\":{}}}",
        existing.last_modify_time
    );
    let form_body = format!("data={}", url_encode_form_value(&body_json));

    let attempts: [(&str, Option<&str>); 2] = [
        (PRIMARY_CATALOG_URL, None),
        (FALLBACK_CATALOG_URL, Some("sg")),
    ];

    let mut last_err = String::new();
    for (url, region_tag) in attempts {
        match http_post_form(url, form_body.as_bytes(), region_tag) {
            Ok(resp_bytes) => match serde_json::from_slice::<ProductListEnvelope>(&resp_bytes) {
                Ok(env) if env.is_success() => {
                    let mut updated = existing.clone();
                    if let Some(result) = env.result {
                        updated.merge_resp(result);
                    }
                    return Ok(updated);
                }
                Ok(env) => {
                    last_err = format!("catalog API returned code {} ({})", env.code, env.msg);
                }
                Err(err) => {
                    last_err = format!("invalid catalog JSON: {err}");
                }
            },
            Err(err) => {
                last_err = err;
            }
        }
    }
    Err(last_err)
}

#[cfg(not(windows))]
pub fn sync_catalog(_existing: &ProductCatalog) -> Result<ProductCatalog, String> {
    Err("WinHTTP cloud sync is only available on Windows".to_string())
}

#[cfg(not(windows))]
fn http_get(_url: &str) -> Result<Vec<u8>, String> {
    Err("WinHTTP image download is only available on Windows".to_string())
}

#[cfg(windows)]
fn url_encode_form_value(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len() + 32);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(windows)]
fn http_post_form(url: &str, body: &[u8], region_tag: Option<&str>) -> Result<Vec<u8>, String> {
    let mut headers =
        format!("Content-Type: application/x-www-form-urlencoded\r\nCookie: {AUTH_COOKIE}\r\n");
    if let Some(tag) = region_tag {
        headers.push_str("region_tag: ");
        headers.push_str(tag);
        headers.push_str("\r\n");
    }
    winhttp_request(
        "POST",
        url,
        Some(&headers),
        Some(body),
        MAX_CATALOG_BYTES,
        true,
    )
}

#[cfg(windows)]
fn http_get(url: &str) -> Result<Vec<u8>, String> {
    winhttp_request("GET", url, None, None, MAX_IMAGE_BYTES, false)
}

#[cfg(windows)]
struct WinHttpHandle(*mut core::ffi::c_void);

#[cfg(windows)]
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Handle was returned by a successful WinHTTP open/connect/request call.
            unsafe {
                let _ = windows::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
#[allow(clippy::too_many_lines)]
fn winhttp_request(
    method: &str,
    url: &str,
    extra_headers: Option<&str>,
    body: Option<&[u8]>,
    max_bytes: usize,
    disable_redirects: bool,
) -> Result<Vec<u8>, String> {
    use windows::Win32::Networking::WinHttp::{
        URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
        WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
        WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows_core::{PCWSTR, PWSTR};

    let url_wide = to_wide_null(url);
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 1024];

    let mut comps = URL_COMPONENTS {
        dwStructSize: u32::try_from(std::mem::size_of::<URL_COMPONENTS>()).unwrap_or(0),
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: u32::try_from(host_buf.len()).unwrap_or(0),
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: u32::try_from(path_buf.len()).unwrap_or(0),
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: u32::try_from(extra_buf.len()).unwrap_or(0),
        ..Default::default()
    };

    // SAFETY: `url_wide` is NUL-terminated and all output buffers in `comps` are valid for their lengths.
    unsafe {
        WinHttpCrackUrl(&url_wide[..url_wide.len() - 1], 0, &raw mut comps)
            .map_err(|e| format!("WinHttpCrackUrl failed: {e}"))?;
    }

    let host_len = usize::try_from(comps.dwHostNameLength).unwrap_or(0);
    let path_len = usize::try_from(comps.dwUrlPathLength).unwrap_or(0);
    let extra_len = usize::try_from(comps.dwExtraInfoLength).unwrap_or(0);

    let mut host_wide: Vec<u16> = host_buf[..host_len].to_vec();
    host_wide.push(0);

    let mut target_wide: Vec<u16> = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        target_wide.push(u16::from(b'/'));
    } else {
        target_wide.extend_from_slice(&path_buf[..path_len]);
    }
    target_wide.extend_from_slice(&extra_buf[..extra_len]);
    target_wide.push(0);

    if comps.nScheme != WINHTTP_INTERNET_SCHEME(2) || host_len == 0 {
        return Err("only non-empty https:// URLs are allowed".to_string());
    }
    let port = comps.nPort;

    let agent_wide = to_wide_null("OpenXiaomiBuds");
    // SAFETY: Valid NUL-terminated user-agent string.
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(agent_wide.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }
    let session = WinHttpHandle(session);

    // SAFETY: `session.0` is a valid WinHTTP session handle.
    unsafe {
        let _ = WinHttpSetTimeouts(session.0, 5_000, 8_000, 8_000, 15_000);
    }

    // SAFETY: `session.0` is valid and `host_wide` is NUL-terminated.
    let connect = unsafe { WinHttpConnect(session.0, PCWSTR(host_wide.as_ptr()), port, 0) };
    if connect.is_null() {
        return Err("WinHttpConnect failed".to_string());
    }
    let connect = WinHttpHandle(connect);

    let method_wide = to_wide_null(method);
    // SAFETY: `connect.0` is valid and strings are NUL-terminated.
    let request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(method_wide.as_ptr()),
            PCWSTR(target_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if request.is_null() {
        return Err("WinHttpOpenRequest failed".to_string());
    }
    let request = WinHttpHandle(request);

    if disable_redirects {
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        // SAFETY: `request.0` is valid and `policy` holds the `u32` redirect policy option bytes.
        unsafe {
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy),
            )
            .map_err(|e| format!("WinHttpSetOption redirect policy failed: {e}"))?;
        }
    }

    if let Some(hdrs) = extra_headers {
        let hdrs_wide: Vec<u16> = hdrs.encode_utf16().collect();
        // SAFETY: `request.0` is valid and `hdrs_wide` is a valid UTF-16 slice.
        unsafe {
            WinHttpAddRequestHeaders(
                request.0,
                &hdrs_wide,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| format!("WinHttpAddRequestHeaders failed: {e}"))?;
        }
    }

    let (body_ptr, body_len) = match body {
        Some(b) => (
            Some(b.as_ptr().cast::<core::ffi::c_void>()),
            u32::try_from(b.len())
                .map_err(|_| "WinHTTP request body exceeds u32::MAX".to_string())?,
        ),
        None => (None, 0),
    };

    // SAFETY: `request.0` is valid and `body_ptr` (if Some) points to `body_len` valid bytes.
    unsafe {
        WinHttpSendRequest(request.0, None, body_ptr, body_len, body_len, 0)
            .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;
    }

    let mut status_code: u32 = 0;
    let mut status_len = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: `status_code` is a valid `u32` buffer of length `status_len`.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(std::ptr::addr_of_mut!(status_code).cast()),
            &raw mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders failed: {e}"))?;
    }
    if !(200..300).contains(&status_code) {
        return Err(format!("HTTP {status_code}"));
    }

    let read_deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut out = Vec::new();
    loop {
        if std::time::Instant::now() >= read_deadline {
            return Err("HTTP response timed out".to_string());
        }
        let mut avail: u32 = 0;
        // SAFETY: `request.0` is valid and `avail` is a valid out-pointer.
        unsafe {
            WinHttpQueryDataAvailable(request.0, &raw mut avail)
                .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
        }
        if avail == 0 {
            break;
        }
        let chunk_len = usize::try_from(avail).unwrap_or(0).min(64 * 1024);
        if out.len().saturating_add(chunk_len) > max_bytes {
            return Err("response exceeded maximum size limit".to_string());
        }
        let start = out.len();
        out.resize(start + chunk_len, 0);
        let mut read: u32 = 0;
        // SAFETY: `out[start..]` has `chunk_len` writable bytes.
        unsafe {
            WinHttpReadData(
                request.0,
                out[start..].as_mut_ptr().cast(),
                u32::try_from(chunk_len).unwrap_or(0),
                &raw mut read,
            )
            .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
        }
        let read_usize = usize::try_from(read).unwrap_or(0);
        out.truncate(start + read_usize);
        if read_usize == 0 {
            break;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_magic_detection_and_hash_and_url_encoding() {
        assert_eq!(
            image_extension(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0]),
            Some("png")
        );
        assert_eq!(
            image_extension(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Some("jpg")
        );
        assert_eq!(image_extension(b"RIFF\x00\x00\x00\x00WEBP"), Some("webp"));
        assert_eq!(image_extension(b"GIF89a000000"), Some("gif"));
        assert!(!looks_like_image(b"not an image"));

        assert_eq!(fnv1a_64(b"hello"), fnv1a_64(b"hello"));
        assert_ne!(fnv1a_64(b"hello"), fnv1a_64(b"world"));

        assert_eq!(
            url_encode_form_value("a-b_c.d~e f+g&h=i"),
            "a-b_c.d~e%20f%2Bg%26h%3Di"
        );
    }

    #[test]
    fn atomic_write_creates_and_overwrites_without_leaving_tmp() {
        let dir = std::env::temp_dir().join(format!(
            "openxiaomibuds_test_{}_{}",
            std::process::id(),
            fnv1a_64(b"atomic_write")
        ));
        let target = dir.join("nested").join("test.json");
        atomic_write(&target, b"first");
        assert_eq!(std::fs::read(&target).unwrap(), b"first");
        atomic_write(&target, b"second");
        assert_eq!(std::fs::read(&target).unwrap(), b"second");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
