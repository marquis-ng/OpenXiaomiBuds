//! OS-agnostic protocol crate for mainstream Xiaomi and Redmi TWS earbuds.
//!
//! Modules:
//! - [`cipher`]: 8-round authentication transform `T(R)`.
//! - [`auth`]: BLE raw (unframed) and SPP (`0x50`/`0x51`) mutual authentication state machines.
//! - [`frame`]: RCSP (`FE DC BA | flags | opcode | len | payload | EF`) framing and stream reassembly.
//! - [`tlv`]: Distinct Device-Config (2-byte type), Target-Info (1-byte type), and Run-Info TLV codecs.
//! - [`advert`]: Passive BLE `0xFD2D` and `0xFF` Fast Connect advertisement parsers.
//! - [`catalog`]: Xiaomi cloud product catalog (`product/get_product_list`) schema and capability overlay.
//! - [`models`]: Domain models for battery, noise control, EQ, spatial audio, gestures, and device info.
//! - [`commands`]: In-scope read/write command builders, parsers, and hard write-safety allowlist.

pub mod advert;
pub mod auth;
pub mod catalog;
pub mod cipher;
pub mod commands;
pub mod frame;
pub mod models;
pub mod tlv;

use thiserror::Error;

/// BLE GATT control service UUID (`0000AF00`).
pub const UUID_GATT_SERVICE: u128 = 0x0000_AF00_0000_1000_8000_0080_5F9B_34FB;

/// Primary BLE GATT host-to-device write characteristic (`0000AF05`).
pub const UUID_GATT_WRITE_PRIMARY: u128 = 0x0000_AF05_0000_1000_8000_0080_5F9B_34FB;

/// Primary BLE GATT device-to-host notify characteristic (`0000AF06`).
pub const UUID_GATT_NOTIFY_PRIMARY: u128 = 0x0000_AF06_0000_1000_8000_0080_5F9B_34FB;

/// Alternate BLE GATT host-to-device write characteristic (`0000AF07`).
pub const UUID_GATT_WRITE_ALT: u128 = 0x0000_AF07_0000_1000_8000_0080_5F9B_34FB;

/// Alternate BLE GATT device-to-host notify characteristic (`0000AF08`).
pub const UUID_GATT_NOTIFY_ALT: u128 = 0x0000_AF08_0000_1000_8000_0080_5F9B_34FB;

/// RFCOMM/SPP UUID fallback order.
pub const UUID_SPP_FALLBACK_ORDER: [u128; 3] = [
    // 1. MIUI fast-connect SPP UUID (0000FD2D)
    0x0000_FD2D_0000_1000_8000_0080_5F9B_34FB,
    // 2. Xiaomi-specific SPP UUID
    0x0000_1101_0000_1000_8000_0085_84D0_1810,
    // 3. Standard SPP UUID
    0x0000_1101_0000_1000_8000_0080_5F9B_34FB,
];

/// 16-bit BLE Service Data UUID (`0xFD2D`, wire little-endian `[0x2D, 0xFD]`).
pub const UUID_BLE_ADVERT_FD2D: u16 = 0xFD2D;

/// Requested BLE ATT MTU (`0x0200` = 512 bytes).
pub const REQUESTED_ATT_MTU: u16 = 512;

/// Default RCSP command timeout in milliseconds (`0x07D0` = 2000 ms).
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 2_000;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("buffer too short: expected at least {expected} bytes, got {actual}")]
    BufferTooShort { expected: usize, actual: usize },

    #[error("invalid RCSP frame magic (expected FE DC BA)")]
    InvalidMagic,

    #[error("invalid RCSP frame terminator (expected 0xEF, got 0x{0:02X})")]
    InvalidTerminator(u8),

    #[error("RCSP frame payload length {len} exceeds maximum allowed ({max})")]
    PayloadTooLarge { len: usize, max: usize },

    #[error("truncated TLV entry: declared {declared} bytes, only {available} available")]
    TruncatedTlv { declared: usize, available: usize },

    #[error("invalid TLV length {0} (too small for type header)")]
    InvalidTlvLength(u8),

    #[error("authentication failed: {0}")]
    AuthFailed(&'static str),

    #[error("write blocked by safety policy: config 0x{0:04X} is not in the verified allowlist")]
    WriteDisallowed(u16),

    #[error("write blocked by safety policy: vendor type 0x{0:02X} is not allowed")]
    VendorWriteDisallowed(u8),

    #[error("invalid value for field {field}: {detail}")]
    InvalidValue {
        field: &'static str,
        detail: &'static str,
    },

    #[error("invalid 0xFD2D advertisement payload")]
    InvalidAdvertisement,
}
