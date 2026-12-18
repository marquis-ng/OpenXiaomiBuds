//! Passive BLE `0xFD2D` Fast Connect service-data parser.

use crate::ProtocolError;
use crate::models::{BatteryCell, BatterySnapshot};

/// Parsed Xiaomi Fast Connect `0xFD2D` BLE advertisement (AD type `0x16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastConnectAdvert {
    pub record_type: u8,
    pub flags: u8,
    pub paired: bool,
    pub tx_power: u8,
    /// Best-effort battery snapshot (`charging` is always `None` in passive adverts).
    pub battery: BatterySnapshot,
    pub sequence: u8,
    /// Authoritative 16-bit extended vendor ID (e.g., `0x2717` for P76).
    pub vendor_id: u16,
    /// Authoritative 16-bit extended product ID (e.g., `0x50E3` / `0x50E5` for P76).
    pub product_id: u16,
}

impl FastConnectAdvert {
    /// Parses raw AD type `0x16` service-data bytes beginning with `[0x2D, 0xFD]`.
    pub fn parse(section: &[u8]) -> Result<Self, ProtocolError> {
        if section.len() < 22 {
            return Err(ProtocolError::BufferTooShort {
                expected: 22,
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

        let product_id = u16::from_le_bytes([section[18], section[19]]);
        let vendor_id = u16::from_le_bytes([section[20], section[21]]);

        Ok(Self {
            record_type: section[2],
            flags: section[6],
            paired: section[7] != 0,
            tx_power: section[13],
            battery,
            sequence: section[17],
            vendor_id,
            product_id,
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
    }
}
