//! Two distinct TLV codecs:
//! - [`DeviceConfigTlv`] (`0xF2`, `0xF3` resp, `0xF4`): 2-byte BE type, `len = 2 + value.len()`,
//!   with special `0x0034` big-data handling (`[len][00][34][inner_len_hi][inner_len_lo][inner...]`).
//! - [`ShortTlv`] (`0x02` target-info resp, `0x08` vendor params, `0x09` run-info resp, `0x0E` status):
//!   1-byte type, `len = 1 + value.len()`.

use crate::ProtocolError;

/// Special big-data config TLV type (`0x0034`) requiring 2-byte inner length parsing.
pub const BIG_DATA_CONFIG_ID: u16 = 0x0034;

/// Device-config TLV (`[len:1][type_hi:1][type_lo:1][value...]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceConfigTlv {
    pub config_id: u16,
    pub value: Vec<u8>,
}

impl DeviceConfigTlv {
    pub fn new(config_id: u16, value: Vec<u8>) -> Self {
        Self { config_id, value }
    }

    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.config_id == BIG_DATA_CONFIG_ID {
            let inner_len =
                u16::try_from(self.value.len()).map_err(|_| ProtocolError::PayloadTooLarge {
                    len: self.value.len(),
                    max: usize::from(u16::MAX),
                })?;
            let outer_len = u8::try_from(4usize + self.value.len()).unwrap_or(u8::MAX);
            let mut out = Vec::with_capacity(5 + self.value.len());
            out.push(outer_len);
            out.extend_from_slice(&self.config_id.to_be_bytes());
            out.extend_from_slice(&inner_len.to_be_bytes());
            out.extend_from_slice(&self.value);
            return Ok(out);
        }
        let declared_len = 2usize + self.value.len();
        if declared_len > usize::from(u8::MAX) {
            return Err(ProtocolError::PayloadTooLarge {
                len: self.value.len(),
                max: usize::from(u8::MAX) - 2,
            });
        }
        let mut out = Vec::with_capacity(1 + declared_len);
        out.push(declared_len as u8);
        out.extend_from_slice(&self.config_id.to_be_bytes());
        out.extend_from_slice(&self.value);
        Ok(out)
    }

    pub fn decode_all(buf: &[u8]) -> Result<Vec<Self>, ProtocolError> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        while idx < buf.len() {
            let len = buf[idx];
            if idx + 3 > buf.len() {
                if len < 2 {
                    return Err(ProtocolError::InvalidTlvLength(len));
                }
                return Err(ProtocolError::TruncatedTlv {
                    declared: usize::from(len),
                    available: buf.len().saturating_sub(idx + 1),
                });
            }
            let config_id = u16::from_be_bytes([buf[idx + 1], buf[idx + 2]]);
            if config_id == BIG_DATA_CONFIG_ID {
                if idx + 5 > buf.len() {
                    return Err(ProtocolError::TruncatedTlv {
                        declared: 4,
                        available: buf.len().saturating_sub(idx + 1),
                    });
                }
                let inner_len = usize::from(u16::from_be_bytes([buf[idx + 3], buf[idx + 4]]));
                #[allow(clippy::cast_possible_truncation)]
                let wrapped_len = (4 + inner_len) as u8;
                if len != 0
                    && len != u8::MAX
                    && len != wrapped_len
                    && usize::from(len) != 2 + inner_len
                {
                    return Err(ProtocolError::InvalidTlvLength(len));
                }
                let end = idx + 5 + inner_len;
                if end > buf.len() {
                    return Err(ProtocolError::TruncatedTlv {
                        declared: inner_len,
                        available: buf.len().saturating_sub(idx + 5),
                    });
                }
                out.push(Self {
                    config_id,
                    value: buf[idx + 5..end].to_vec(),
                });
                idx = end;
            } else {
                if len < 2 {
                    return Err(ProtocolError::InvalidTlvLength(len));
                }
                let end = idx + 1 + usize::from(len);
                if end > buf.len() {
                    return Err(ProtocolError::TruncatedTlv {
                        declared: usize::from(len),
                        available: buf.len().saturating_sub(idx + 1),
                    });
                }
                out.push(Self {
                    config_id,
                    value: buf[idx + 3..end].to_vec(),
                });
                idx = end;
            }
        }
        Ok(out)
    }
}

/// 1-byte-type TLV (`[len:1][type:1][value...]`) used by `0x02`, `0x08`, `0x09`, and `0x0E`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortTlv {
    pub tag: u8,
    pub value: Vec<u8>,
}

impl ShortTlv {
    pub fn new(tag: u8, value: Vec<u8>) -> Self {
        Self { tag, value }
    }

    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let declared_len = 1usize + self.value.len();
        if declared_len > usize::from(u8::MAX) {
            return Err(ProtocolError::PayloadTooLarge {
                len: self.value.len(),
                max: usize::from(u8::MAX) - 1,
            });
        }
        let mut out = Vec::with_capacity(1 + declared_len);
        out.push(declared_len as u8);
        out.push(self.tag);
        out.extend_from_slice(&self.value);
        Ok(out)
    }

    pub fn decode_all(buf: &[u8]) -> Result<Vec<Self>, ProtocolError> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        while idx < buf.len() {
            let len = buf[idx];
            if len < 1 {
                return Err(ProtocolError::InvalidTlvLength(len));
            }
            let end = idx + 1 + usize::from(len);
            if end > buf.len() {
                return Err(ProtocolError::TruncatedTlv {
                    declared: usize::from(len),
                    available: buf.len().saturating_sub(idx + 1),
                });
            }
            out.push(Self {
                tag: buf[idx + 1],
                value: buf[idx + 2..end].to_vec(),
            });
            idx = end;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_device_config_tlv_and_big_data_exception() {
        let buf = [
            0x04, 0x00, 0x0B, 0x02, 0x01, 0x05, 0x00, 0x34, 0x00, 0x03, 0xAA, 0xBB, 0xCC,
        ];
        let tlvs = DeviceConfigTlv::decode_all(&buf).unwrap();
        assert_eq!(tlvs.len(), 2);
        assert_eq!(tlvs[0], DeviceConfigTlv::new(0x000B, vec![0x02, 0x01]));
        assert_eq!(
            tlvs[1],
            DeviceConfigTlv::new(0x0034, vec![0xAA, 0xBB, 0xCC])
        );
    }

    #[test]
    fn encodes_and_decodes_big_data_config_0x0034() {
        let payload = vec![0x5Au8; 300];
        let tlv = DeviceConfigTlv::new(BIG_DATA_CONFIG_ID, payload.clone());
        let encoded = tlv.encode().expect("0x0034 big-data encode");
        assert_eq!(&encoded[1..5], &[0x00, 0x34, 0x01, 0x2C]);
        let decoded = DeviceConfigTlv::decode_all(&encoded).expect("0x0034 big-data decode");
        assert_eq!(
            decoded,
            vec![DeviceConfigTlv::new(BIG_DATA_CONFIG_ID, payload)]
        );
    }

    #[test]
    fn decodes_target_info_tlvs() {
        let buf = [0x04, 0x07, 0x5A, 0x64, 0x32, 0x04, 0x00, 0x50, 0x37, 0x36];
        let tlvs = ShortTlv::decode_all(&buf).unwrap();
        assert_eq!(tlvs.len(), 2);
        assert_eq!(tlvs[0], ShortTlv::new(0x07, vec![0x5A, 0x64, 0x32]));
        assert_eq!(tlvs[1], ShortTlv::new(0x00, b"P76".to_vec()));
    }

    #[test]
    fn decodes_big_data_0x0034_with_zero_outer_len() {
        // outer_len=0, config_id=0x0034 (BE: 00 34), real_len=0x0002 (BE: 00 02), val=[0xAA, 0xBB]
        let raw = [0x00, 0x00, 0x34, 0x00, 0x02, 0xAA, 0xBB];
        let tlvs = DeviceConfigTlv::decode_all(&raw).unwrap();
        assert_eq!(tlvs.len(), 1);
        assert_eq!(tlvs[0].config_id, BIG_DATA_CONFIG_ID);
        assert_eq!(tlvs[0].value, vec![0xAA, 0xBB]);
    }

    #[test]
    fn decodes_big_data_0x0034_with_ff_sentinel_and_short_inner_len() {
        let raw = [0xFF, 0x00, 0x34, 0x00, 0x02, 0xAA, 0xBB];
        let tlvs = DeviceConfigTlv::decode_all(&raw).unwrap();
        assert_eq!(
            tlvs,
            vec![DeviceConfigTlv::new(BIG_DATA_CONFIG_ID, vec![0xAA, 0xBB])]
        );
    }

    #[test]
    fn rejects_big_data_0x0034_with_mismatched_outer_len() {
        // outer_len=0x10 doesn't match sentinel (0x00/0xFF), 2+inner_len (4), or 4+inner_len (6).
        let raw = [0x10, 0x00, 0x34, 0x00, 0x02, 0xAA, 0xBB];
        assert!(matches!(
            DeviceConfigTlv::decode_all(&raw),
            Err(ProtocolError::InvalidTlvLength(0x10))
        ));
    }

    #[test]
    fn big_data_tlv_accepts_wrapped_outer_length() {
        let payload = vec![0xAB; 260];
        let mut wire = Vec::new();
        wire.push((4usize + payload.len()) as u8); // 264 as u8 == 8
        wire.extend_from_slice(&BIG_DATA_CONFIG_ID.to_be_bytes());
        wire.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        wire.extend_from_slice(&payload);
        let decoded = DeviceConfigTlv::decode_all(&wire).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].config_id, BIG_DATA_CONFIG_ID);
        assert_eq!(decoded[0].value, payload);
    }

    #[test]
    fn short_tlv_encode_and_error_paths() {
        let tlv = ShortTlv::new(0x07, vec![0x50, 0x60]);
        let wire = tlv.encode().unwrap();
        assert_eq!(wire, vec![0x03, 0x07, 0x50, 0x60]);
        assert_eq!(ShortTlv::decode_all(&wire).unwrap(), vec![tlv]);

        // Zero-length value (len == 1) is valid.
        let empty = ShortTlv::decode_all(&[0x01, 0x05]).unwrap();
        assert_eq!(empty, vec![ShortTlv::new(0x05, vec![])]);

        // Error cases.
        assert!(matches!(
            ShortTlv::decode_all(&[0x00, 0x05]),
            Err(ProtocolError::InvalidTlvLength(0))
        ));
        assert!(matches!(
            ShortTlv::decode_all(&[0x05, 0x05, 0x01]),
            Err(ProtocolError::TruncatedTlv {
                declared: 5,
                available: 2
            })
        ));
        assert!(matches!(
            ShortTlv::new(0x01, vec![0u8; 255]).encode(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
    }

    #[test]
    fn device_config_tlv_encode_and_decode_error_paths() {
        assert!(matches!(
            DeviceConfigTlv::new(0x0001, vec![0u8; 254]).encode(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
        assert!(matches!(
            DeviceConfigTlv::new(BIG_DATA_CONFIG_ID, vec![0u8; 65536]).encode(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
        assert!(matches!(
            DeviceConfigTlv::decode_all(&[0x01, 0x00]),
            Err(ProtocolError::InvalidTlvLength(1))
        ));
        assert!(matches!(
            DeviceConfigTlv::decode_all(&[0x04, 0x00]),
            Err(ProtocolError::TruncatedTlv { .. })
        ));
        assert!(matches!(
            DeviceConfigTlv::decode_all(&[0x01, 0x00, 0x01]),
            Err(ProtocolError::InvalidTlvLength(1))
        ));
        assert!(matches!(
            DeviceConfigTlv::decode_all(&[0x00, 0x00, 0x34, 0x00]),
            Err(ProtocolError::TruncatedTlv { .. })
        ));
        assert!(matches!(
            DeviceConfigTlv::decode_all(&[0x00, 0x00, 0x34, 0x00, 0x04, 0xAA]),
            Err(ProtocolError::TruncatedTlv {
                declared: 4,
                available: 1
            })
        ));
    }
}
