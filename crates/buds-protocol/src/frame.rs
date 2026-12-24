//! RCSP frame encoder, decoder, and streaming reassembler.

use std::time::{Duration, Instant};

use crate::ProtocolError;

pub(crate) const FRAME_STALL_TIMEOUT: Duration = Duration::from_secs(5);

pub const FRAME_MAGIC: [u8; 3] = [0xFE, 0xDC, 0xBA];
pub const FRAME_TERMINATOR: u8 = 0xEF;

/// Conservative upper bound on a single RCSP payload to reject corrupted length headers.
pub const MAX_PAYLOAD_LEN: usize = 4096;

/// Target application ID for earphone companions (`4`).
pub const TARGET_APP_EARPHONE: u8 = 0x04;

pub mod flags {
    use super::TARGET_APP_EARPHONE;

    pub const BIT_IS_COMMAND: u8 = 0x80;
    pub const BIT_RESPONSE_REQUIRED: u8 = 0x40;

    /// Host-to-device command expecting a response (`0xC4`).
    pub const CMD_WITH_RESPONSE: u8 = BIT_IS_COMMAND | BIT_RESPONSE_REQUIRED | TARGET_APP_EARPHONE;

    /// Command without response (`0x84`).
    pub const CMD_NO_RESPONSE: u8 = BIT_IS_COMMAND | TARGET_APP_EARPHONE;

    /// Response frame for target application 4 (`0x04`).
    pub const RESPONSE: u8 = TARGET_APP_EARPHONE;
}

pub mod opcode {
    pub const GET_TARGET_INFO: u8 = 0x02;
    pub const SET_TARGET_INFO: u8 = 0x08;
    pub const GET_DEVICE_RUN_INFO: u8 = 0x09;
    pub const REPORT_DEVICE_STATUS: u8 = 0x0E;
    pub const AUTH_CHALLENGE: u8 = 0x50;
    pub const AUTH_RESULT: u8 = 0x51;
    pub const SET_DEVICE_CONFIG: u8 = 0xF2;
    pub const GET_DEVICE_CONFIG: u8 = 0xF3;
    pub const NOTIFY_DEVICE_CONFIG: u8 = 0xF4;
}

/// Decoded RCSP frame: `FE DC BA | flags | opcode | len(2B BE) | payload | EF`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcspFrame {
    pub flags: u8,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

impl RcspFrame {
    /// Builds an earphone command frame (`payload = [seq] || params`).
    pub fn command(opcode: u8, sequence: u8, params: &[u8], expect_response: bool) -> Self {
        let mut payload = Vec::with_capacity(1 + params.len());
        payload.push(sequence);
        payload.extend_from_slice(params);
        Self {
            flags: if expect_response {
                flags::CMD_WITH_RESPONSE
            } else {
                flags::CMD_NO_RESPONSE
            },
            opcode,
            payload,
        }
    }

    /// Builds a minimal success response (`[0x00][seq]`) for commands that request an ACK.
    pub fn ack_response(opcode: u8, sequence: u8) -> Self {
        Self {
            flags: flags::RESPONSE,
            opcode,
            payload: vec![0x00, sequence],
        }
    }

    pub fn is_command(&self) -> bool {
        (self.flags & flags::BIT_IS_COMMAND) != 0
    }

    pub fn requires_response(&self) -> bool {
        (self.flags & flags::BIT_RESPONSE_REQUIRED) != 0
    }

    pub fn command_sequence(&self) -> Option<u8> {
        self.is_command()
            .then(|| self.payload.first().copied())
            .flatten()
    }

    pub fn command_params(&self) -> &[u8] {
        if self.is_command() && self.payload.len() > 1 {
            &self.payload[1..]
        } else {
            &[]
        }
    }

    pub fn response_status(&self) -> Option<u8> {
        (!self.is_command())
            .then(|| self.payload.first().copied())
            .flatten()
    }

    pub fn response_sequence(&self) -> Option<u8> {
        (!self.is_command())
            .then(|| self.payload.get(1).copied())
            .flatten()
    }

    pub fn response_params(&self) -> &[u8] {
        if !self.is_command() && self.payload.len() > 2 {
            &self.payload[2..]
        } else {
            &[]
        }
    }

    /// Fallibly encodes the frame onto the wire, rejecting payloads larger than `MAX_PAYLOAD_LEN`.
    pub fn try_encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.payload.len() > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge {
                len: self.payload.len(),
                max: MAX_PAYLOAD_LEN,
            });
        }
        let len =
            u16::try_from(self.payload.len()).map_err(|_| ProtocolError::PayloadTooLarge {
                len: self.payload.len(),
                max: MAX_PAYLOAD_LEN,
            })?;
        let mut out = Vec::with_capacity(8 + self.payload.len());
        out.extend_from_slice(&FRAME_MAGIC);
        out.push(self.flags);
        out.push(self.opcode);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&self.payload);
        out.push(FRAME_TERMINATOR);
        Ok(out)
    }

    /// Encodes the frame onto the wire.
    pub fn encode(&self) -> Vec<u8> {
        self.try_encode().unwrap_or_else(|_| {
            panic!(
                "RCSP payload length {} exceeds MAX_PAYLOAD_LEN ({MAX_PAYLOAD_LEN})",
                self.payload.len()
            )
        })
    }

    /// Decodes one complete frame starting at index 0, returning `(frame, bytes_consumed)`.
    pub fn decode(buf: &[u8]) -> Result<(Self, usize), ProtocolError> {
        if buf.len() < 8 {
            return Err(ProtocolError::BufferTooShort {
                expected: 8,
                actual: buf.len(),
            });
        }
        if buf[0..3] != FRAME_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let frame_flags = buf[3];
        let frame_opcode = buf[4];
        let payload_len = usize::from(u16::from_be_bytes([buf[5], buf[6]]));
        if payload_len > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge {
                len: payload_len,
                max: MAX_PAYLOAD_LEN,
            });
        }
        let total = 7 + payload_len + 1;
        if buf.len() < total {
            return Err(ProtocolError::BufferTooShort {
                expected: total,
                actual: buf.len(),
            });
        }
        let terminator = buf[7 + payload_len];
        if terminator != FRAME_TERMINATOR {
            return Err(ProtocolError::InvalidTerminator(terminator));
        }
        Ok((
            Self {
                flags: frame_flags,
                opcode: frame_opcode,
                payload: buf[7..7 + payload_len].to_vec(),
            },
            total,
        ))
    }
}

/// Length-driven streaming reassembler for fragmented BLE notifications or RFCOMM reads.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    offset: usize,
    pending_since: Option<Instant>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn compact(&mut self) {
        if self.offset == 0 {
            return;
        }
        if self.offset >= self.buf.len() {
            self.buf.clear();
        } else {
            self.buf.drain(..self.offset);
        }
        self.offset = 0;
    }

    /// Appends incoming transport bytes and extracts all complete frames.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<RcspFrame> {
        const MAX_SLICE: usize = 8 + MAX_PAYLOAD_LEN;
        let mut frames = Vec::new();
        if chunk.is_empty() {
            self.push_slice(&[], &mut frames);
        } else {
            for part in chunk.chunks(MAX_SLICE) {
                self.push_slice(part, &mut frames);
            }
        }
        frames
    }

    fn push_slice(&mut self, chunk: &[u8], frames: &mut Vec<RcspFrame>) {
        let was_stalled = self
            .pending_since
            .is_some_and(|since| since.elapsed() > FRAME_STALL_TIMEOUT);
        self.buf.extend_from_slice(chunk);
        let cur = &self.buf[self.offset..];
        // Only abandon a stalled partial frame if a newer FE DC BA magic arrived after it
        // AND the leading bytes do not already form a complete, valid frame whose final chunk
        // merely arrived >5s later (even if its payload contains FE DC BA).
        let completes_valid_frame = cur.len() >= 8 && cur[0..3] == FRAME_MAGIC && {
            let payload_len = usize::from(u16::from_be_bytes([cur[5], cur[6]]));
            let total = 7 + payload_len + 1;
            payload_len <= MAX_PAYLOAD_LEN
                && cur.len() >= total
                && cur[total - 1] == FRAME_TERMINATOR
        };
        if was_stalled
            && !completes_valid_frame
            && cur.len() >= 6
            && let Some(next_magic) = cur[3..].windows(3).position(|w| w == FRAME_MAGIC)
        {
            self.offset += 3 + next_magic;
            self.pending_since = None;
        }

        loop {
            let cur = &self.buf[self.offset..];
            if cur.len() < 8 {
                if cur.is_empty() {
                    self.pending_since = None;
                } else {
                    self.pending_since.get_or_insert_with(Instant::now);
                }
                break;
            }
            if cur[0..3] != FRAME_MAGIC {
                if let Some(pos) = cur.windows(3).position(|w| w == FRAME_MAGIC) {
                    self.offset += pos;
                    continue;
                }
                // Retain up to 2 trailing bytes in case `FE DC BA` is split across chunks.
                let keep = cur.len().min(2);
                self.offset += cur.len() - keep;
                if self.offset >= self.buf.len() {
                    self.pending_since = None;
                } else {
                    self.pending_since.get_or_insert_with(Instant::now);
                }
                break;
            }

            let payload_len = usize::from(u16::from_be_bytes([cur[5], cur[6]]));
            if payload_len > MAX_PAYLOAD_LEN {
                // Skip past the false magic byte and attempt resync on any subsequent frame.
                self.offset += 1;
                self.pending_since = None;
                continue;
            }

            let total = 7 + payload_len + 1;
            if cur.len() < total {
                self.pending_since.get_or_insert_with(Instant::now);
                break;
            }

            let Ok((frame, consumed)) = RcspFrame::decode(&cur[..total]) else {
                self.offset += 1;
                self.pending_since = None;
                continue;
            };
            self.offset += consumed;
            self.pending_since = None;
            frames.push(frame);
        }
        self.compact();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_hex(s: &str) -> Vec<u8> {
        let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..clean.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn frame_roundtrip_vectors() {
        let get_0b = RcspFrame::command(opcode::GET_DEVICE_CONFIG, 0x00, &[0x00, 0x0B], true);
        assert_eq!(
            get_0b.encode(),
            from_hex("FE DC BA C4 F3 00 03 00 00 0B EF")
        );

        let set_anc = RcspFrame::command(opcode::SET_TARGET_INFO, 0x00, &[0x02, 0x04, 0x01], true);
        assert_eq!(
            set_anc.encode(),
            from_hex("FE DC BA C4 08 00 04 00 02 04 01 EF")
        );

        let enable_wear =
            RcspFrame::command(opcode::SET_TARGET_INFO, 0x00, &[0x02, 0x06, 0x00], true);
        assert_eq!(
            enable_wear.encode(),
            from_hex("FE DC BA C4 08 00 04 00 02 06 00 EF")
        );
    }

    #[test]
    fn streaming_decoder_reassembles_fragmented_frames() {
        let raw1 = from_hex("FE DC BA 84 0E 00 06 00 04 00 5A 64 32 EF");
        let raw2 = from_hex("FE DC BA 04 F3 00 07 00 00 04 00 0B 02 01 EF");
        let mut combined = raw1;
        combined.extend_from_slice(&raw2);

        let mut dec = FrameDecoder::new();
        let mut out = Vec::new();
        for chunk in combined.chunks(5) {
            out.extend(dec.push(chunk));
        }
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].opcode, opcode::REPORT_DEVICE_STATUS);
        assert_eq!(out[1].opcode, opcode::GET_DEVICE_CONFIG);
        assert_eq!(out[1].response_status(), Some(0x00));
    }

    #[test]
    fn decoder_resyncs_past_invalid_terminator_and_split_magic() {
        let mut dec = FrameDecoder::new();
        // Corrupted frame followed back-to-back in the same chunk by a valid frame
        let bad = from_hex("FEDCBA C0 02 0002 0102 00");
        let good = from_hex("FEDCBA C0 02 0005 01 FFFFFFFF EF");
        let mut combined = bad;
        combined.extend_from_slice(&good);
        let frames = dec.push(&combined);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].opcode, 0x02);

        // Split magic across chunks after leading junk
        let mut dec2 = FrameDecoder::new();
        assert_eq!(
            dec2.push(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0xFE, 0xDC]),
            Vec::new()
        );
        let tail = from_hex("BA C0 02 0005 01 FFFFFFFF EF");
        let frames2 = dec2.push(&tail);
        assert_eq!(frames2.len(), 1);
        assert_eq!(frames2[0].opcode, 0x02);
    }

    #[test]
    fn stalled_decoder_preserves_delayed_valid_chunk_and_resyncs_on_new_magic() {
        let valid = RcspFrame::command(0x03, 0x01, &[0x01, 0x02], true).encode();
        let mut dec = FrameDecoder::new();
        assert_eq!(dec.push(&valid[..5]), Vec::new());
        // Simulate a 6-second stall before the tail arrives: no newer magic -> still decodes!
        dec.pending_since = Some(Instant::now().checked_sub(Duration::from_secs(6)).unwrap());
        let frames = dec.push(&valid[5..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].opcode, 0x03);

        // Now simulate a truncated frame followed by a fresh valid frame after a 6-second stall.
        let mut dec2 = FrameDecoder::new();
        assert_eq!(dec2.push(&valid[..5]), Vec::new());
        dec2.pending_since = Some(Instant::now().checked_sub(Duration::from_secs(6)).unwrap());
        let frames2 = dec2.push(&valid);
        assert_eq!(frames2.len(), 1);
        assert_eq!(frames2[0].opcode, 0x03);
    }

    #[test]
    fn try_encode_rejects_oversized_payload_and_decoder_tracks_short_pending() {
        let big = RcspFrame::command(0x01, 1, &vec![0u8; MAX_PAYLOAD_LEN + 1], false);
        assert!(matches!(
            big.try_encode(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));

        let mut dec = FrameDecoder::new();
        assert_eq!(dec.push(&[0xFE, 0xDC, 0xBA, 0x00]), [] as [RcspFrame; 0]);
        assert!(dec.pending_since.is_some());
    }

    #[test]
    fn decode_error_paths_and_accessors() {
        assert!(matches!(
            RcspFrame::decode(&[0xFE, 0xDC, 0xBA]),
            Err(ProtocolError::BufferTooShort {
                expected: 8,
                actual: 3
            })
        ));
        assert!(matches!(
            RcspFrame::decode(&[0x00, 0x00, 0x00, 0xC0, 0x02, 0x00, 0x00, 0xEF]),
            Err(ProtocolError::InvalidMagic)
        ));
        assert!(matches!(
            RcspFrame::decode(&[0xFE, 0xDC, 0xBA, 0xC0, 0x02, 0xFF, 0xFF, 0xEF]),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
        assert!(matches!(
            RcspFrame::decode(&[0xFE, 0xDC, 0xBA, 0xC0, 0x02, 0x00, 0x05, 0x01, 0xEF]),
            Err(ProtocolError::BufferTooShort {
                expected: 13,
                actual: 9
            })
        ));
        assert!(matches!(
            RcspFrame::decode(&[0xFE, 0xDC, 0xBA, 0xC0, 0x02, 0x00, 0x00, 0xAA]),
            Err(ProtocolError::InvalidTerminator(0xAA))
        ));

        let cmd = RcspFrame::command(0xF3, 0x42, &[0xAA, 0xBB], true);
        assert_eq!(cmd.command_sequence(), Some(0x42));
        assert_eq!(cmd.command_params(), &[0xAA, 0xBB]);
        assert_eq!(cmd.response_status(), None);
        assert_eq!(cmd.response_sequence(), None);
        assert_eq!(cmd.response_params(), &[] as &[u8]);

        let ack = RcspFrame::ack_response(0x0E, 0x19);
        assert!(!ack.is_command());
        assert_eq!(ack.command_sequence(), None);
        assert_eq!(ack.command_params(), &[] as &[u8]);
        assert_eq!(ack.response_status(), Some(0x00));
        assert_eq!(ack.response_sequence(), Some(0x19));
        assert_eq!(ack.response_params(), &[] as &[u8]);
    }

    #[test]
    fn decoder_handles_oversized_chunk_and_resets_pending_on_oversized_payload_len() {
        // Chunk larger than MAX_SLICE (4104) with a valid frame spanning the slice boundary.
        let frame = RcspFrame::command(0x03, 0x07, &[0x11, 0x22, 0x33], true);
        let wire = frame.encode();
        let mut blob = vec![0x00u8; 4100];
        blob.extend_from_slice(&wire);
        let mut dec = FrameDecoder::new();
        let decoded = dec.push(&blob);
        assert_eq!(decoded, vec![frame.clone()]);

        // Regression for B31: skipping oversized payload_len must clear pending_since.
        let mut dec2 = FrameDecoder::new();
        let mut bad_then_partial = vec![0xFE, 0xDC, 0xBA, 0xC0, 0x02, 0xFF, 0xFF, 0xEF];
        bad_then_partial.extend_from_slice(&wire[..4]);
        dec2.pending_since = Some(Instant::now().checked_sub(Duration::from_secs(10)).unwrap());
        assert_eq!(dec2.push(&bad_then_partial), [] as [RcspFrame; 0]);
        // pending_since should be freshly stamped, not the expired 10s-ago timestamp.
        assert!(dec2.pending_since.unwrap().elapsed() < Duration::from_secs(2));
        assert_eq!(dec2.push(&wire[4..]), vec![frame]);
    }
}
