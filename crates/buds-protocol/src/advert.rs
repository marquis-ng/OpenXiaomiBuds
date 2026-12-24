//! Passive BLE Xiaomi Fast Connect advertisement parsers:
//! - AD type `0x16` Service Data (`0xFD2D`, `[0x2D, 0xFD]` prefix).
//! - AD type `0xFF` Manufacturer Specific Data (`[cid_hi, cid_lo, 0x16|0x17, 0x01]` prefix,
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
    /// Battery snapshot (`0xFD2D`: `charging` is `Some(true)` when bit 7 is set, else `None`).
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
        if section[..2] != crate::UUID_BLE_ADVERT_FD2D.to_le_bytes() || section[2] != 0x01 {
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
    /// `[cid_hi, cid_lo, 0x16|0x17, 0x01]` (26-byte payload emitted by `miwear_ble_update_ble_adv_data`).
    ///
    /// Layout (after the AD length and `0xFF` type header):
    /// - `[0..2]`: company ID (any value except big-endian `0x038F`, i.e. `[0x03, 0x8F]`)
    /// - `[2..4]`: `0x16` or `0x17` (`MiWear` Fast Connect V3 marker) + `0x01` (record type)
    /// - `[5]`: `minorId` bits `1..=3` and EDR MAC slot selector bit `0` (`0` = `[13..19]`, `1` = `[20..26]`)
    /// - `[6]`: primary TWS/case/EDR status flags (`0x80` master2slave, `0x04` edrConnected, `0x02` boxStatus)
    /// - `[7]`: Right earbud battery (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown)
    /// - `[8]`: Left earbud battery (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown)
    /// - `[9]`: Charging case battery (bit 7 = charging, bits 0..=6 = percent, `0xFF` = unknown)
    /// - `[13..19]` / `[20..26]`: Embedded Classic EDR MAC in `MiWear` wire order `[M1, M0, M2, M5, M4, M3]`
    /// - `[19]`: rolling sequence byte
    pub fn parse_manufacturer_data(section: &[u8]) -> Result<Self, ProtocolError> {
        if section.len() < 26 {
            return Err(ProtocolError::BufferTooShort {
                expected: 26,
                actual: section.len(),
            });
        }
        // APK `ParseScanData.parseBleScanMsg` uses big-endian `CHexConver.bytesToInt(b0, b1)`
        // and rejects `0x038F` (wire bytes `[0x03, 0x8F]`).
        let company_id = u16::from_be_bytes([section[0], section[1]]);
        if company_id == 0x038F || !matches!(section[2], 0x16 | 0x17) || section[3] != 0x01 {
            return Err(ProtocolError::InvalidAdvertisement);
        }

        let battery = BatterySnapshot {
            right: BatteryCell::from_rcsp_byte(section[7]),
            left: BatteryCell::from_rcsp_byte(section[8]),
            case: BatteryCell::from_rcsp_byte(section[9]),
        };

        // Reconstruct canonical big-endian 48-bit EDR MAC from BES wire order [M1, M0, M2, M5, M4, M3].
        // Per APK ParseScanData.parseBleScanMsg: (section[5] & 0x01) == 0 selects [13..19], else [20..26].
        let mac_bytes = if (section[5] & 0x01) == 0 {
            [
                0,
                0,
                section[14],
                section[13],
                section[15],
                section[18],
                section[17],
                section[16],
            ]
        } else {
            [
                0,
                0,
                section[21],
                section[20],
                section[22],
                section[25],
                section[24],
                section[23],
            ]
        };
        let mac = u64::from_be_bytes(mac_bytes);
        let edr_address = (mac != 0 && mac != 0x0000_FFFF_FFFF_FFFF).then_some(mac);

        Ok(Self {
            record_type: section[3],
            flags: section[6],
            // Paired status lives in the optional trailing scan-response record, not section[5].
            paired: false,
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
        // Slot 0 (bit 0 == 0): 11:22:33:44:55:66 -> wire order [22, 11, 33, 66, 55, 44]
        // Slot 1 (bit 0 == 1): AA:BB:CC:DD:EE:FF -> wire order [BB, AA, CC, FF, EE, DD]
        let mut raw: [u8; 26] = [
            0xFF, 0xFF, 0x16, 0x01, 0x01, 0x51, 0x20, 0x94, // Right: 20% charging (0x80 | 20)
            0x0F, // Left: 15% not charging
            0xFF, // Case: unknown
            0x11, 0x22, 0x33, // model bytes
            0x22, 0x11, 0x33, 0x66, 0x55, 0x44, // slot 0 addr
            0x07, // seq
            0xBB, 0xAA, 0xCC, 0xFF, 0xEE, 0xDD, // slot 1 addr
        ];
        let adv_slot1 = FastConnectAdvert::parse_manufacturer_data(&raw).unwrap();
        assert_eq!(adv_slot1.record_type, 0x01);
        assert_eq!(adv_slot1.battery.right.percent, Some(20));
        assert_eq!(adv_slot1.battery.right.charging, Some(true));
        assert_eq!(adv_slot1.battery.left.percent, Some(15));
        assert_eq!(adv_slot1.battery.left.charging, Some(false));
        assert_eq!(adv_slot1.battery.case.percent, None);
        assert_eq!(adv_slot1.battery.case.charging, None);
        assert_eq!(adv_slot1.edr_address, Some(0xAA_BB_CC_DD_EE_FF));
        assert_eq!(adv_slot1.sequence, 0x07);
        assert!(!adv_slot1.paired);

        // Bit 0 == 0 selects slot 0 and V3 marker 0x17 is also accepted.
        raw[2] = 0x17;
        raw[5] = 0x50;
        let adv_slot0 = FastConnectAdvert::parse_manufacturer_data(&raw).unwrap();
        assert_eq!(adv_slot0.edr_address, Some(0x11_22_33_44_55_66));
    }

    #[test]
    fn rejects_short_or_wrong_manufacturer_data() {
        assert!(FastConnectAdvert::parse_manufacturer_data(&[0xFF; 10]).is_err());
        let mut wrong = [0u8; 26];
        wrong[0] = 0x03;
        wrong[1] = 0x8F;
        wrong[2] = 0x16;
        wrong[3] = 0x01;
        assert!(FastConnectAdvert::parse_manufacturer_data(&wrong).is_err());
    }

    #[test]
    fn accepts_non_ffff_company_id_manufacturer_data() {
        let mut raw = [0u8; 26];
        raw[0] = 0x8F;
        raw[1] = 0x03; // big-endian 0x8F03 != 0x038F, accepted by APK 27-byte branch
        raw[2] = 0x17;
        raw[3] = 0x01;
        raw[7] = 80;
        raw[8] = 90;
        raw[9] = 100;
        let adv = FastConnectAdvert::parse_manufacturer_data(&raw).unwrap();
        assert_eq!(adv.battery.right.percent, Some(80));
        assert_eq!(adv.battery.left.percent, Some(90));
        assert_eq!(adv.battery.case.percent, Some(100));
    }

    #[test]
    fn fd2d_and_manufacturer_data_edge_cases() {
        // Short 0xFD2D payload
        assert!(FastConnectAdvert::parse(&[0x2D, 0xFD, 0x01]).is_err());
        // Wrong UUID
        let mut bad_uuid = [0u8; 22];
        bad_uuid[0] = 0xAA;
        bad_uuid[1] = 0xBB;
        assert!(FastConnectAdvert::parse(&bad_uuid).is_err());
        // Valid 18-byte 0xFD2D without VID/PID
        let mut short_fd2d = [0u8; 18];
        short_fd2d[0] = 0x2D;
        short_fd2d[1] = 0xFD;
        short_fd2d[2] = 0x01;
        short_fd2d[3] = 0x01;
        short_fd2d[14] = 50;
        let parsed = FastConnectAdvert::parse(&short_fd2d).unwrap();
        assert_eq!(parsed.vendor_id, 0);
        assert_eq!(parsed.product_id, 0);
        assert_eq!(parsed.battery.right.percent, Some(50));

        // All-zero and all-FF MACs in manufacturer data are filtered out -> None
        let mut mfr = [0u8; 26];
        mfr[0] = 0x8F;
        mfr[1] = 0x03;
        mfr[2] = 0x16;
        mfr[3] = 0x01;
        assert_eq!(
            FastConnectAdvert::parse_manufacturer_data(&mfr)
                .unwrap()
                .edr_address,
            None
        );
        mfr[13..19].fill(0xFF);
        assert_eq!(
            FastConnectAdvert::parse_manufacturer_data(&mfr)
                .unwrap()
                .edr_address,
            None
        );
    }
}
