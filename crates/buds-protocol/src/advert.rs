//! Passive BLE Xiaomi Fast Connect advertisement parsers:
//! - AD type `0x16` Service Data (`0xFD2D`, `[0x2D, 0xFD]` prefix).
//! - AD type `0xFF` Manufacturer Specific Data (`[0xFF, 0xFF, 0x16, 0x01]` prefix,
//!   continuously broadcast by P76 and newer `MiWear` earbuds while out of the case).

use crate::ProtocolError;
use crate::models::{BatteryCell, BatterySnapshot};

/// Parsed Xiaomi Fast Connect BLE advertisement (AD type `0x16` `0xFD2D` or AD type `0xFF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastConnectAdvert {
    pub record_type: u8,
    pub flags: u8,
    pub paired: bool,
    pub tx_power: u8,
    /// Battery snapshot (`charging` is `None` for `0xFD2D`, or `Some(bool)` for `0xFF` adverts).
    pub battery: BatterySnapshot,
    pub sequence: u8,
    /// Authoritative 16-bit extended vendor ID when present (e.g., `0x2717` for P76; `0` in `0xFF`).
    pub vendor_id: u16,
    /// Authoritative 16-bit extended product ID when present (e.g., `0x50E3` / `0x50E5`; `0` in `0xFF`).
    pub product_id: u16,
    /// Embedded Classic BR/EDR Bluetooth MAC address when present (e.g., `0xFF` adverts).
    pub edr_address: Option<u64>,
}

impl FastConnectAdvert {
    /// Parses raw AD type `0x16` service-data bytes beginning with `[0x2D, 0xFD]`.
    pub fn parse(section: &[u8]) -> Result<Self, ProtocolError> {
        if section.len() < 18 {
            return Err(ProtocolError::BufferTooShort {
                expected: 18,
                actual: section.len(),
            });
        }
        if section[0] != 0x2D || section[1] != 0xFD || section[2] != 0x01 {
            return Err(ProtocolError::InvalidAdvertisement);
        }

        // Byte offsets: 14 = Right, 15 = Left, 16 = Case.
        let battery = BatterySnapshot {
            right: BatteryCell::from_advert_byte(section[14]),
            left: BatteryCell::from_advert_byte(section[15]),
            case: BatteryCell::from_advert_byte(section[16]),
        };

        let (product_id, vendor_id) = if section.len() >= 22 {
            (
                u16::from_le_bytes([section[18], section[19]]),
                u16::from_le_bytes([section[20], section[21]]),
            )
        } else {
            (0, 0)
        };

        Ok(Self {
            record_type: section[2],
            flags: section[6],
            paired: (section[7] & 0x02) != 0,
            tx_power: section[13],
            battery,
            sequence: section[17],
            vendor_id,
            product_id,
            edr_address: None,
        })
    }

    /// Parses raw AD type `0xFF` Manufacturer Specific Data bytes beginning with
    /// `[0xFF, 0xFF, 0x16, 0x01]` (26-byte payload emitted by `miwear_ble_update_ble_adv_data`).
    ///
    /// Layout (after the AD length and `0xFF` type header):
    /// - `[0..2]`: `0xFF, 0xFF` (company ID)
    /// - `[2..4]`: `0x16, 0x01` (`MiWear` Fast Connect marker + record type)
    /// - `[5]`: status flags (`0x51` / `0xA0` / `0x41` / `0x80`)
    /// - `[6]`: secondary flags
    /// - `[7]`: Right earbud battery (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown)
    /// - `[8]`: Left earbud battery (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown)
    /// - `[9]`: Charging case battery (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown)
    /// - `[13..19]`: Embedded Classic EDR MAC in `MiWear` wire order `[M1, M0, M2, M5, M4, M3]`
    /// - `[19]`: rolling sequence byte
    pub fn parse_manufacturer_data(section: &[u8]) -> Result<Self, ProtocolError> {
        if section.len() < 26 {
            return Err(ProtocolError::BufferTooShort {
                expected: 26,
                actual: section.len(),
            });
        }
        if section[0] != 0xFF || section[1] != 0xFF || section[2] != 0x16 || section[3] != 0x01 {
            return Err(ProtocolError::InvalidAdvertisement);
        }

        let battery = BatterySnapshot {
            right: BatteryCell::from_rcsp_byte(section[7]),
            left: BatteryCell::from_rcsp_byte(section[8]),
            case: BatteryCell::from_rcsp_byte(section[9]),
        };

        // Reconstruct canonical big-endian 48-bit EDR MAC from BES wire order [M1, M0, M2, M5, M4, M3].
        let mac_bytes = [
            0,
            0,
            section[14],
            section[13],
            section[15],
            section[18],
            section[17],
            section[16],
        ];
        let mac = u64::from_be_bytes(mac_bytes);
        let edr_address = (mac != 0 && mac != 0x0000_FFFF_FFFF_FFFF).then_some(mac);

        Ok(Self {
            record_type: section[3],
            flags: section[6],
            paired: section[5] != 0,
            tx_power: 0,
            battery,
            sequence: section[19],
            vendor_id: 0,
            product_id: 0,
            edr_address,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fd2d_advert_example() {
        let raw: [u8; 22] = [
            0x2D, 0xFD, 0x01, 0x17, 0xE3, 0x50, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x5A, 0x64, 0x32, 0x01, 0xE3, 0x50, 0x17, 0x27,
        ];
        let adv = FastConnectAdvert::parse(&raw).unwrap();
        assert_eq!(adv.record_type, 0x01);
        assert_eq!(adv.vendor_id, 0x2717);
        assert_eq!(adv.product_id, 0x50E3);
        assert_eq!(adv.battery.right.percent, Some(90));
        assert_eq!(adv.battery.left.percent, Some(100));
        assert_eq!(adv.battery.case.percent, Some(50));
        assert_eq!(adv.battery.left.charging, None);
        assert_eq!(adv.edr_address, None);
        assert!(!adv.paired);

        // 18-byte FD2D advert (no trailing VID/PID) with bit 0 set (not paired) vs bit 1 set (paired).
        let mut short_unpaired = [0u8; 18];
        short_unpaired.copy_from_slice(&raw[..18]);
        short_unpaired[7] = 0x01;
        let adv_unpaired = FastConnectAdvert::parse(&short_unpaired).unwrap();
        assert!(!adv_unpaired.paired);
        assert_eq!(adv_unpaired.vendor_id, 0);
        assert_eq!(adv_unpaired.product_id, 0);

        short_unpaired[7] = 0x02;
        let adv_paired = FastConnectAdvert::parse(&short_unpaired).unwrap();
        assert!(adv_paired.paired);
    }

    #[test]
    fn parses_manufacturer_data_advert_with_battery_and_edr_mac() {
        // Canonical EDR MAC: AA:BB:CC:DD:EE:FF -> wire order [BB, AA, CC, FF, EE, DD]
        let raw: [u8; 26] = [
            0xFF, 0xFF, 0x16, 0x01, 0x01, 0x51, 0x20, 0x94, // Right: 20% charging (0x80 | 20)
            0x0F, // Left: 15% not charging
            0xFF, // Case: unknown
            0x11, 0x22, 0x33, // model bytes
            0xBB, 0xAA, 0xCC, 0xFF, 0xEE, 0xDD, // right_addr
            0x07, // seq
            0xBB, 0xAA, 0xCC, 0xFF, 0xEE, 0xDD, // left_addr
        ];
        let adv = FastConnectAdvert::parse_manufacturer_data(&raw).unwrap();
        assert_eq!(adv.record_type, 0x01);
        assert_eq!(adv.battery.right.percent, Some(20));
        assert_eq!(adv.battery.right.charging, Some(true));
        assert_eq!(adv.battery.left.percent, Some(15));
        assert_eq!(adv.battery.left.charging, Some(false));
        assert_eq!(adv.battery.case.percent, None);
        assert_eq!(adv.battery.case.charging, None);
        assert_eq!(adv.edr_address, Some(0xAA_BB_CC_DD_EE_FF));
        assert_eq!(adv.sequence, 0x07);
    }

    #[test]
    fn rejects_short_or_wrong_manufacturer_data() {
        assert!(FastConnectAdvert::parse_manufacturer_data(&[0xFF; 10]).is_err());
        let mut wrong = [0u8; 26];
        wrong[0] = 0x8F;
        wrong[1] = 0x03;
        assert!(FastConnectAdvert::parse_manufacturer_data(&wrong).is_err());
    }
}
