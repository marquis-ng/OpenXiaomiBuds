//! BLE raw (unframed) and SPP (`0x50`/`0x51`) mutual authentication state machines.

use std::time::Instant;

use crate::ProtocolError;
use crate::cipher::auth_transform;
use crate::frame::{
    FRAME_MAGIC, FRAME_STALL_TIMEOUT, FRAME_TERMINATOR, MAX_PAYLOAD_LEN, RcspFrame, flags, opcode,
};

/// 5-byte BLE raw pass token (`02 70 61 73 73` = `0x02 || "pass"`).
pub const BLE_PASS_TOKEN: [u8; 5] = [0x02, b'p', b'a', b's', b's'];

/// Protocol version byte used in SPP `0x50`/`0x51` auth payloads.
pub const SPP_AUTH_VERSION: u8 = 0x01;

/// Action returned by the BLE raw authentication state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BleAuthAction {
    /// Transmit these raw (unframed) bytes to the GATT write characteristic.
    SendRaw(Vec<u8>),
    /// Partial notification buffered; wait for remaining bytes.
    Continue,
    /// Authentication succeeded; switch the transport to RCSP framing.
    Authenticated,
}

/// Mutual raw BLE authentication state machine.
#[derive(Debug, Clone)]
pub struct BleAuthMachine {
    state: BleAuthState,
    host_challenge: [u8; 16],
    rx_buf: Vec<u8>,
    rcsp_buf: Vec<u8>,
    rcsp_pending_since: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BleAuthState {
    Init,
    WaitingDeviceResponse,
    WaitingDeviceChallenge,
    WaitingFinalPass,
    Authenticated,
    Failed,
}

impl BleAuthMachine {
    pub fn new(host_challenge: [u8; 16]) -> Self {
        Self {
            state: BleAuthState::Init,
            host_challenge,
            rx_buf: Vec::new(),
            rcsp_buf: Vec::new(),
            rcsp_pending_since: None,
        }
    }

    pub fn is_authenticated(&self) -> bool {
        self.state == BleAuthState::Authenticated
    }

    /// Returns `true` if the host has not yet received the device's `0x01 || T(R1)` reply.
    pub fn is_awaiting_initial_response(&self) -> bool {
        self.state == BleAuthState::WaitingDeviceResponse
    }

    /// Returns any coalesced post-authentication bytes that arrived in the same BLE notification
    /// right after the 5-byte `0x02 || "pass"` token so they can be fed into the RCSP `FrameDecoder`.
    pub fn take_remaining_bytes(&mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.rx_buf);
        if !self.rcsp_buf.is_empty() {
            out.extend_from_slice(&self.rcsp_buf);
            self.rcsp_buf.clear();
        }
        self.rcsp_pending_since = None;
        out
    }

    fn fail(&mut self, reason: &'static str) -> ProtocolError {
        self.state = BleAuthState::Failed;
        self.rx_buf.clear();
        self.rcsp_buf.clear();
        self.rcsp_pending_since = None;
        ProtocolError::AuthFailed(reason)
    }

    /// Starts the handshake (Step 1: `00 || R1`).
    pub fn start(&mut self) -> Vec<u8> {
        self.state = BleAuthState::WaitingDeviceResponse;
        self.rx_buf.clear();
        self.rcsp_buf.clear();
        self.rcsp_pending_since = None;
        let mut out = Vec::with_capacity(17);
        out.push(0x00);
        out.extend_from_slice(&self.host_challenge);
        out
    }

    /// Strips complete unsolicited RCSP frames (`FE DC BA ... EF`) from `buf`, buffering
    /// fragmented candidates until `0xEF` can be verified or `FRAME_STALL_TIMEOUT` elapses.
    ///
    /// Appends any leading non-RCSP bytes to `out_non_rcsp`, leaving any pending incomplete
    /// candidate RCSP frame in `buf`.
    fn drain_rcsp_candidates(
        buf: &mut Vec<u8>,
        pending_since: &mut Option<Instant>,
        out_non_rcsp: &mut Vec<u8>,
    ) {
        let mut cursor = 0usize;
        while cursor < buf.len() {
            let cur = &buf[cursor..];
            if !cur.starts_with(&FRAME_MAGIC) {
                out_non_rcsp.push(cur[0]);
                cursor += 1;
                *pending_since = None;
                continue;
            }
            let stalled = pending_since.is_some_and(|since| since.elapsed() > FRAME_STALL_TIMEOUT);
            if cur.len() >= 7 {
                let payload_len = usize::from(u16::from_be_bytes([cur[5], cur[6]]));
                if payload_len > MAX_PAYLOAD_LEN {
                    out_non_rcsp.push(cur[0]);
                    cursor += 1;
                    *pending_since = None;
                    continue;
                }
                let total_len = 8 + payload_len;
                if cur.len() >= total_len {
                    if cur[total_len - 1] == FRAME_TERMINATOR {
                        cursor += total_len;
                    } else {
                        out_non_rcsp.push(cur[0]);
                        cursor += 1;
                    }
                    *pending_since = None;
                } else if stalled {
                    out_non_rcsp.push(cur[0]);
                    cursor += 1;
                    *pending_since = None;
                } else {
                    pending_since.get_or_insert_with(Instant::now);
                    if cursor > 0 {
                        buf.drain(..cursor);
                    }
                    return;
                }
            } else if stalled {
                out_non_rcsp.push(cur[0]);
                cursor += 1;
                *pending_since = None;
            } else {
                pending_since.get_or_insert_with(Instant::now);
                if cursor > 0 {
                    buf.drain(..cursor);
                }
                return;
            }
        }
        buf.clear();
        *pending_since = None;
    }

    fn strip_leading_rcsp_from_rx_buf(&mut self) {
        if !self.rx_buf.starts_with(&FRAME_MAGIC) {
            return;
        }
        let mut merged = std::mem::take(&mut self.rx_buf);
        merged.extend_from_slice(&self.rcsp_buf);
        self.rcsp_buf = merged;
        let mut non_rcsp = Vec::new();
        Self::drain_rcsp_candidates(
            &mut self.rcsp_buf,
            &mut self.rcsp_pending_since,
            &mut non_rcsp,
        );
        self.rx_buf = non_rcsp;
    }

    /// Processes an incoming raw BLE notification during authentication, buffering split chunks.
    pub fn on_notify(&mut self, data: &[u8]) -> Result<BleAuthAction, ProtocolError> {
        const MAX_AUTH_RX_BUF: usize = (MAX_PAYLOAD_LEN + 8) * 2;
        if !matches!(
            self.state,
            BleAuthState::Init | BleAuthState::Authenticated | BleAuthState::Failed
        ) {
            let mut filtered = Vec::new();
            if !self.rcsp_buf.is_empty() || data.starts_with(&FRAME_MAGIC) {
                if self.rcsp_buf.len().saturating_add(data.len()) > MAX_AUTH_RX_BUF {
                    return Err(self.fail("BLE auth receive buffer exceeded limit"));
                }
                self.rcsp_buf.extend_from_slice(data);
                Self::drain_rcsp_candidates(
                    &mut self.rcsp_buf,
                    &mut self.rcsp_pending_since,
                    &mut filtered,
                );
            } else {
                filtered.extend_from_slice(data);
            }
            if !filtered.is_empty() {
                if self.rx_buf.len().saturating_add(filtered.len()) > MAX_AUTH_RX_BUF {
                    return Err(self.fail("BLE auth receive buffer exceeded limit"));
                }
                self.rx_buf.extend_from_slice(&filtered);
            }
            self.strip_leading_rcsp_from_rx_buf();
            if self.rx_buf.is_empty() {
                return Ok(BleAuthAction::Continue);
            }
        }
        match self.state {
            BleAuthState::WaitingDeviceResponse => {
                if self.rx_buf.len() < 17 {
                    return Ok(BleAuthAction::Continue);
                }
                let pkt: Vec<u8> = self.rx_buf.drain(..17).collect();
                if pkt[0] != 0x01 {
                    return Err(self.fail("expected 17-byte 0x01 || T(R1) response"));
                }
                let expected = auth_transform(&self.host_challenge);
                if pkt[1..17] != expected {
                    return Err(self.fail("device T(R1) mismatch"));
                }
                self.state = BleAuthState::WaitingDeviceChallenge;
                Ok(BleAuthAction::SendRaw(BLE_PASS_TOKEN.to_vec()))
            }
            BleAuthState::WaitingDeviceChallenge => {
                if self.rx_buf.len() < 17 {
                    return Ok(BleAuthAction::Continue);
                }
                let pkt: Vec<u8> = self.rx_buf.drain(..17).collect();
                if pkt[0] != 0x00 {
                    return Err(self.fail("expected 17-byte 0x00 || R2 device challenge"));
                }
                let mut peer_challenge = [0u8; 16];
                peer_challenge.copy_from_slice(&pkt[1..17]);
                let proof = auth_transform(&peer_challenge);
                let mut out = Vec::with_capacity(17);
                out.push(0x01);
                out.extend_from_slice(&proof);
                self.state = BleAuthState::WaitingFinalPass;
                Ok(BleAuthAction::SendRaw(out))
            }
            BleAuthState::WaitingFinalPass => {
                if self.rx_buf.len() < BLE_PASS_TOKEN.len() {
                    return Ok(BleAuthAction::Continue);
                }
                if self.rx_buf[..5] != BLE_PASS_TOKEN {
                    return Err(self.fail("expected final pass token"));
                }
                self.rx_buf.drain(..BLE_PASS_TOKEN.len());
                self.state = BleAuthState::Authenticated;
                Ok(BleAuthAction::Authenticated)
            }
            BleAuthState::Init => Err(ProtocolError::AuthFailed("handshake not started")),
            BleAuthState::Failed => Err(ProtocolError::AuthFailed("authentication already failed")),
            BleAuthState::Authenticated => Ok(BleAuthAction::Authenticated),
        }
    }
}

/// Action returned by the SPP framed (`0x50`/`0x51`) authentication state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SppAuthAction {
    /// Transmit this RCSP frame and continue waiting for the next handshake frame.
    SendFrame(RcspFrame),
    /// Transmit this final RCSP frame (e.g. `0x51 pairResult=1` on `T(R1)` mismatch, or the `0x51`
    /// response when the device rejects auth), then immediately fail and close the channel.
    SendFrameAndFail {
        frame: RcspFrame,
        reason: &'static str,
    },
    /// Frame was ignored (non-auth opcode, unmatched `(opcode, seq)` response, or out-of-stage
    /// `0x50`/`0x51`) or was the expected `0x51` ACK; keep waiting.
    Continue,
    /// Handshake complete (`AUTH_STAGE_OK`); transmit the `0x51` response frame if present.
    Authenticated(Option<RcspFrame>),
}

/// Mutual RCSP-framed SPP authentication state machine:
/// - `AuthNone` -> `AuthStageTarget` -> `AuthStageSelf` -> `Authenticated`.
/// - Non-`0x50`/`0x51` frames arriving before authentication completes are silently dropped.
/// - Responses whose `(opcode, seq)` do not match the pending outgoing command are discarded
///   without aborting.
/// - Out-of-stage `0x50`/`0x51` commands or responses are ignored without aborting.
#[derive(Debug, Clone)]
pub struct SppAuthMachine {
    state: SppAuthState,
    host_challenge: [u8; 16],
    next_seq: u8,
    challenge_seq: Option<u8>,
    result_seq: Option<u8>,
    awaiting_challenge_resp: bool,
    awaiting_result_ack: bool,
    saw_result_ack: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SppAuthState {
    Init,
    /// Host sent `0x50` challenge and awaits matching `0x50` response.
    AuthNone,
    /// Host verified `T(R1)`, sent `0x51`, awaits device `0x50`.
    AuthStageTarget,
    /// Host answered device `0x50`, awaits device `0x51` command.
    AuthStageSelf,
    /// Device sent `0x51` with `pairResult == 0`.
    Authenticated,
    /// Terminal failure after `SendFrameAndFail` (rejects further frames).
    Failed,
}

impl SppAuthMachine {
    pub fn new(host_challenge: [u8; 16]) -> Self {
        Self::new_with_seq(host_challenge, 0)
    }

    /// Creates a new state machine starting `opCodeSn` allocation at `start_seq`
    /// so sequence numbers remain monotonic across reconnects.
    pub fn new_with_seq(host_challenge: [u8; 16], start_seq: u8) -> Self {
        Self {
            state: SppAuthState::Init,
            host_challenge,
            next_seq: start_seq,
            challenge_seq: None,
            result_seq: None,
            awaiting_challenge_resp: false,
            awaiting_result_ack: false,
            saw_result_ack: false,
        }
    }

    /// Returns `true` if the device already acknowledged our `0x51` pass command (`status = 0x00`).
    #[cfg(test)]
    pub(crate) fn saw_host_result_ack(&self) -> bool {
        self.saw_result_ack
    }

    /// Returns `true` if our outgoing `0x51` result command is still awaiting its matching ACK.
    pub fn is_awaiting_result_ack(&self) -> bool {
        self.awaiting_result_ack
    }

    pub fn is_authenticated(&self) -> bool {
        self.state == SppAuthState::Authenticated
    }

    fn alloc_seq(&mut self) -> u8 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        seq
    }

    /// Starts the SPP handshake by sending the initial `0x50` `[01][R1]` challenge.
    pub fn start(&mut self) -> RcspFrame {
        self.state = SppAuthState::AuthNone;
        let seq = self.alloc_seq();
        self.challenge_seq = Some(seq);
        self.result_seq = None;
        self.awaiting_challenge_resp = true;
        self.awaiting_result_ack = false;
        self.saw_result_ack = false;
        let mut params = Vec::with_capacity(17);
        params.push(SPP_AUTH_VERSION);
        params.extend_from_slice(&self.host_challenge);
        RcspFrame::command(opcode::AUTH_CHALLENGE, seq, &params, true)
    }

    /// Processes an incoming RCSP frame during SPP authentication.
    pub fn on_frame(&mut self, frame: &RcspFrame) -> Result<SppAuthAction, ProtocolError> {
        match self.state {
            SppAuthState::Init => return Err(ProtocolError::AuthFailed("SPP auth not started")),
            SppAuthState::Authenticated => return Ok(SppAuthAction::Authenticated(None)),
            SppAuthState::Failed => {
                return Err(ProtocolError::AuthFailed("SPP auth already failed"));
            }
            SppAuthState::AuthNone
            | SppAuthState::AuthStageTarget
            | SppAuthState::AuthStageSelf => {}
        }

        // Before authentication completes, drop any non-0x50/0x51 frame
        // (`0x0E`, `0xF4`, `0x09`, `0xF2`, `0xF3`, etc.) without ACKing or aborting.
        if frame.opcode != opcode::AUTH_CHALLENGE && frame.opcode != opcode::AUTH_RESULT {
            return Ok(SppAuthAction::Continue);
        }

        if !frame.is_command() {
            return self.on_response(frame);
        }
        self.on_command(frame)
    }

    fn on_response(&mut self, frame: &RcspFrame) -> Result<SppAuthAction, ProtocolError> {
        match frame.opcode {
            opcode::AUTH_CHALLENGE => {
                // Match response by `(opcode, seq)`; drop unmatched responses.
                if !self.awaiting_challenge_resp || frame.response_sequence() != self.challenge_seq
                {
                    return Ok(SppAuthAction::Continue);
                }
                // Ignore if not in `AuthNone` stage.
                if self.state != SppAuthState::AuthNone {
                    return Ok(SppAuthAction::Continue);
                }
                self.awaiting_challenge_resp = false;

                let params = frame.response_params();
                let verified = frame.response_status() == Some(0x00)
                    && params.len() == 17
                    && params[1..17] == auth_transform(&self.host_challenge);

                let seq = self.alloc_seq();
                if verified {
                    // Advance to `AuthStageTarget` and send `0x51` with `pairResult = 0`.
                    self.state = SppAuthState::AuthStageTarget;
                    self.result_seq = Some(seq);
                    self.awaiting_result_ack = true;
                    Ok(SppAuthAction::SendFrame(RcspFrame::command(
                        opcode::AUTH_RESULT,
                        seq,
                        &[SPP_AUTH_VERSION, 0x00],
                        true,
                    )))
                } else {
                    // Send `0x51` with `pairResult = 1`, then immediately fail and close the channel.
                    let fail_frame = RcspFrame::command(
                        opcode::AUTH_RESULT,
                        seq,
                        &[SPP_AUTH_VERSION, 0x01],
                        true,
                    );
                    let reason = if frame.response_status() != Some(0x00) {
                        "nonzero 0x50 response status"
                    } else if params.len() != 17 {
                        "invalid 0x50 response payload"
                    } else {
                        "SPP device T(R1) mismatch"
                    };
                    self.state = SppAuthState::Failed;
                    Ok(SppAuthAction::SendFrameAndFail {
                        frame: fail_frame,
                        reason,
                    })
                }
            }
            opcode::AUTH_RESULT => {
                // Match response by `(opcode, seq)`; drop unmatched responses.
                if !self.awaiting_result_ack || frame.response_sequence() != self.result_seq {
                    return Ok(SppAuthAction::Continue);
                }
                self.awaiting_result_ack = false;
                if frame.response_status() != Some(0x00) {
                    self.state = SppAuthState::Failed;
                    return Err(ProtocolError::AuthFailed("nonzero 0x51 ACK status"));
                }
                // Keep waiting for incoming device `0x50`/`0x51` commands.
                self.saw_result_ack = true;
                Ok(SppAuthAction::Continue)
            }
            _ => Ok(SppAuthAction::Continue),
        }
    }

    fn on_command(&mut self, frame: &RcspFrame) -> Result<SppAuthAction, ProtocolError> {
        match frame.opcode {
            opcode::AUTH_CHALLENGE => {
                // Ignore incoming `0x50` unless in `AuthStageTarget`.
                if self.state != SppAuthState::AuthStageTarget {
                    return Ok(SppAuthAction::Continue);
                }
                let Some(seq) = frame.command_sequence() else {
                    self.state = SppAuthState::Failed;
                    return Err(ProtocolError::AuthFailed("missing sequence on 0x50"));
                };
                let params = frame.command_params();
                if params.len() != 17 {
                    self.state = SppAuthState::Failed;
                    return Err(ProtocolError::AuthFailed("invalid device 0x50 payload"));
                }
                let mut peer_challenge = [0u8; 16];
                peer_challenge.copy_from_slice(&params[1..17]);
                let proof = auth_transform(&peer_challenge);

                let mut body = Vec::with_capacity(19);
                body.push(0x00); // status success
                body.push(seq);
                // APK `BluetoothAuth.e` always responds with `versionResponse = 1`.
                body.push(1);
                body.extend_from_slice(&proof);

                self.state = SppAuthState::AuthStageSelf;
                Ok(SppAuthAction::SendFrame(RcspFrame {
                    flags: flags::RESPONSE,
                    opcode: opcode::AUTH_CHALLENGE,
                    payload: body,
                }))
            }
            opcode::AUTH_RESULT => {
                // Ignore incoming `0x51` unless in `AuthStageSelf`.
                if self.state != SppAuthState::AuthStageSelf {
                    return Ok(SppAuthAction::Continue);
                }
                let Some(seq) = frame.command_sequence() else {
                    self.state = SppAuthState::Failed;
                    return Err(ProtocolError::AuthFailed("missing sequence on 0x51"));
                };
                let params = frame.command_params();
                if params.len() < 2 {
                    self.state = SppAuthState::Failed;
                    return Err(ProtocolError::AuthFailed("invalid device 0x51 payload"));
                }
                let pair_result = params[1];
                // Always reply with `[status=0x00][seq][version]` before advancing or failing.
                let reply = RcspFrame {
                    flags: flags::RESPONSE,
                    opcode: opcode::AUTH_RESULT,
                    // APK `BluetoothAuth.r` always responds with `versionResponse = 1`.
                    payload: vec![0x00, seq, 1],
                };
                if pair_result == 0x00 {
                    self.state = SppAuthState::Authenticated;
                    Ok(SppAuthAction::Authenticated(Some(reply)))
                } else {
                    self.state = SppAuthState::Failed;
                    Ok(SppAuthAction::SendFrameAndFail {
                        frame: reply,
                        reason: "device rejected SPP auth result",
                    })
                }
            }
            _ => Ok(SppAuthAction::Continue),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ble_raw_auth_handshake() {
        let r1 = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
            0x0E, 0x0F,
        ];
        let mut machine = BleAuthMachine::new(r1);
        let step1 = machine.start();
        assert_eq!(step1[0], 0x00);
        assert_eq!(&step1[1..], &r1);

        let mut step2 = vec![0x01];
        step2.extend_from_slice(&auth_transform(&r1));
        assert_eq!(
            machine.on_notify(&step2).unwrap(),
            BleAuthAction::SendRaw(BLE_PASS_TOKEN.to_vec())
        );

        let r2 = [0xFFu8; 16];
        let mut step4 = vec![0x00];
        step4.extend_from_slice(&r2);
        let step5 = machine.on_notify(&step4).unwrap();
        let mut expected_step5 = vec![0x01];
        expected_step5.extend_from_slice(&auth_transform(&r2));
        assert_eq!(step5, BleAuthAction::SendRaw(expected_step5));

        // Tolerates longer trailing notifications whose first 5 bytes match the pass token,
        // preserving coalesced post-auth bytes for the RCSP frame decoder.
        let step6 = [0x02, b'p', b'a', b's', b's', 0xFE, 0xDC, 0xBA];
        assert_eq!(
            machine.on_notify(&step6).unwrap(),
            BleAuthAction::Authenticated
        );
        assert!(machine.is_authenticated());
        assert_eq!(machine.take_remaining_bytes(), vec![0xFE, 0xDC, 0xBA]);
    }

    #[test]
    fn spp_auth_accepts_0x51_ack_before_device_challenge() {
        let r1 = [0x11u8; 16];
        let mut machine = SppAuthMachine::new(r1);
        let start = machine.start();
        assert_eq!(start.opcode, opcode::AUTH_CHALLENGE);

        let mut dev_resp_payload = vec![0x00, 0x00, SPP_AUTH_VERSION];
        dev_resp_payload.extend_from_slice(&auth_transform(&r1));
        let dev_resp = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: dev_resp_payload,
        };
        let host_51 = match machine.on_frame(&dev_resp).unwrap() {
            SppAuthAction::SendFrame(f) => f,
            other => panic!("expected 0x51 command, got {other:?}"),
        };
        assert_eq!(host_51.opcode, opcode::AUTH_RESULT);

        // Device ACKs our 0x51 before issuing its own 0x50 challenge.
        let ack_51 =
            RcspFrame::ack_response(opcode::AUTH_RESULT, host_51.command_sequence().unwrap());
        assert_eq!(machine.on_frame(&ack_51).unwrap(), SppAuthAction::Continue);
        assert!(machine.saw_host_result_ack());

        let r2 = [0x22u8; 16];
        let mut dev_chal_params = vec![SPP_AUTH_VERSION];
        dev_chal_params.extend_from_slice(&r2);
        let dev_chal = RcspFrame::command(opcode::AUTH_CHALLENGE, 7, &dev_chal_params, true);
        let host_proof = match machine.on_frame(&dev_chal).unwrap() {
            SppAuthAction::SendFrame(f) => f,
            other => panic!("expected 0x50 response, got {other:?}"),
        };
        assert_eq!(host_proof.opcode, opcode::AUTH_CHALLENGE);
        assert_eq!(&host_proof.response_params()[1..17], &auth_transform(&r2));

        let final_51 = RcspFrame::command(opcode::AUTH_RESULT, 8, &[SPP_AUTH_VERSION, 0x00], true);
        let reply = match machine.on_frame(&final_51).unwrap() {
            SppAuthAction::Authenticated(Some(r)) => r,
            other => panic!("expected Authenticated(Some(reply)), got {other:?}"),
        };
        assert_eq!(reply.opcode, opcode::AUTH_RESULT);
        assert_eq!(reply.flags, flags::RESPONSE);
        assert_eq!(reply.payload, vec![0x00, 8, SPP_AUTH_VERSION]);
        assert!(machine.is_authenticated());
    }

    #[test]
    fn spp_auth_ignores_non_auth_and_stale_frames() {
        let r1 = [0x33u8; 16];
        let mut m = SppAuthMachine::new_with_seq(r1, 42);
        let start = m.start();
        assert_eq!(start.command_sequence(), Some(42));

        // Unsolicited 0x0E status report and 0xF4 config notify before auth must be dropped.
        let status_0e = RcspFrame::command(opcode::REPORT_DEVICE_STATUS, 1, &[0x01, 0x02], true);
        let notify_f4 = RcspFrame::command(opcode::NOTIFY_DEVICE_CONFIG, 2, &[0x00, 0x0C], true);
        assert_eq!(m.on_frame(&status_0e).unwrap(), SppAuthAction::Continue);
        assert_eq!(m.on_frame(&notify_f4).unwrap(), SppAuthAction::Continue);

        // Stale 0x50 response with wrong opCodeSn (e.g. from prior session) must be dropped.
        let mut stale_resp = vec![0x00, 41, SPP_AUTH_VERSION];
        stale_resp.extend_from_slice(&[0xAA; 16]);
        let stale_50 = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: stale_resp,
        };
        assert_eq!(m.on_frame(&stale_50).unwrap(), SppAuthAction::Continue);

        // Out-of-stage device 0x50 command in AuthNone must be ignored.
        let mut dev_chal_params = vec![SPP_AUTH_VERSION];
        dev_chal_params.extend_from_slice(&[0x44u8; 16]);
        let early_dev_50 = RcspFrame::command(opcode::AUTH_CHALLENGE, 9, &dev_chal_params, true);
        assert_eq!(m.on_frame(&early_dev_50).unwrap(), SppAuthAction::Continue);

        // Real matching 0x50 response still succeeds cleanly.
        let mut good_resp = vec![0x00, 42, SPP_AUTH_VERSION];
        good_resp.extend_from_slice(&auth_transform(&r1));
        let good_50 = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: good_resp,
        };
        let host_51 = match m.on_frame(&good_50).unwrap() {
            SppAuthAction::SendFrame(f) => f,
            other => panic!("expected 0x51 command, got {other:?}"),
        };
        assert_eq!(host_51.command_sequence(), Some(43));

        // Duplicate late 0x50 response or 0x0E/0xF4 in AuthStageTarget must be ignored.
        assert_eq!(m.on_frame(&good_50).unwrap(), SppAuthAction::Continue);
        assert_eq!(m.on_frame(&notify_f4).unwrap(), SppAuthAction::Continue);
        // Out-of-stage device 0x51 command in AuthStageTarget must be ignored.
        let early_51 = RcspFrame::command(opcode::AUTH_RESULT, 10, &[SPP_AUTH_VERSION, 0x00], true);
        assert_eq!(m.on_frame(&early_51).unwrap(), SppAuthAction::Continue);
    }

    #[test]
    fn spp_auth_sends_fail_0x51_on_t_r1_mismatch() {
        let r1 = [0x55u8; 16];
        let mut m = SppAuthMachine::new_with_seq(r1, 10);
        let _ = m.start();

        let mut bad_resp = vec![0x00, 10, SPP_AUTH_VERSION];
        bad_resp.extend_from_slice(&[0x00; 16]);
        let bad_50 = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: bad_resp,
        };
        match m.on_frame(&bad_50).unwrap() {
            SppAuthAction::SendFrameAndFail { frame, reason } => {
                assert_eq!(frame.opcode, opcode::AUTH_RESULT);
                assert_eq!(frame.command_sequence(), Some(11));
                assert_eq!(frame.command_params(), &[SPP_AUTH_VERSION, 0x01]);
                assert_eq!(reason, "SPP device T(R1) mismatch");
            }
            other => panic!("expected SendFrameAndFail, got {other:?}"),
        }
    }

    #[test]
    fn ble_raw_auth_ignores_short_split_unsolicited_rcsp_header() {
        let host_challenge = [0x11u8; 16];
        let mut machine = BleAuthMachine::new(host_challenge);
        let _ = machine.start();

        // 10-byte RCSP frame (header 7 + payload 2 + 0xEF) split as 4 bytes + 6 bytes
        let rcsp_frame = [0xFE, 0xDC, 0xBA, 0xC0, 0x0E, 0x00, 0x02, 0xAA, 0xBB, 0xEF];
        assert_eq!(
            machine.on_notify(&rcsp_frame[..4]).unwrap(),
            BleAuthAction::Continue
        );
        assert_eq!(
            machine.on_notify(&rcsp_frame[4..]).unwrap(),
            BleAuthAction::Continue
        );

        // Next valid auth reply must still parse cleanly without rx_buf poisoning
        let mut reply = Vec::with_capacity(17);
        reply.push(0x01);
        reply.extend_from_slice(&auth_transform(&host_challenge));
        assert_eq!(
            machine.on_notify(&reply).unwrap(),
            BleAuthAction::SendRaw(BLE_PASS_TOKEN.to_vec())
        );
    }

    #[test]
    fn ble_raw_auth_ignores_unsolicited_rcsp_frames() {
        let r1 = [0x77u8; 16];
        let mut machine = BleAuthMachine::new(r1);
        let _ = machine.start();

        // Unsolicited RCSP frame (FE DC BA ...) during raw BLE auth is silently ignored.
        let rcsp = [0xFE, 0xDC, 0xBA, 0xC0, 0x0E, 0x00, 0x02, 0x01, 0x00, 0xEF];
        assert_eq!(machine.on_notify(&rcsp).unwrap(), BleAuthAction::Continue);

        let mut step2 = vec![0x01];
        step2.extend_from_slice(&auth_transform(&r1));
        assert_eq!(
            machine.on_notify(&step2).unwrap(),
            BleAuthAction::SendRaw(BLE_PASS_TOKEN.to_vec())
        );
    }

    #[test]
    fn ble_auth_tracks_initial_response_state() {
        let mut m = BleAuthMachine::new([1u8; 16]);
        assert!(!m.is_awaiting_initial_response());
        let _ = m.start();
        assert!(m.is_awaiting_initial_response());
    }

    #[test]
    fn spp_auth_accepts_v2_and_responds_with_version_1() {
        let host_chal = [0x11u8; 16];
        let dev_chal = [0x22u8; 16];
        let mut m = SppAuthMachine::new(host_chal);
        let start = m.start();
        let seq = start.command_sequence().unwrap();

        // Device responds to 0x50 with version 0x02 + encrypted host_chal
        let mut resp_payload = vec![0x00, seq, 0x02];
        resp_payload.extend_from_slice(&auth_transform(&host_chal));
        let resp = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: resp_payload,
        };
        let act = m.on_frame(&resp).unwrap();
        assert!(matches!(act, SppAuthAction::SendFrame(_)));

        // Device sends reverse 0x50 challenge with version 0x02
        let mut rev_params = vec![0x02];
        rev_params.extend_from_slice(&dev_chal);
        let rev = RcspFrame::command(opcode::AUTH_CHALLENGE, 0x05, &rev_params, true);
        match m.on_frame(&rev).unwrap() {
            SppAuthAction::SendFrame(reply) => {
                assert_eq!(reply.response_params()[0], 0x01);
                assert_eq!(&reply.response_params()[1..17], &auth_transform(&dev_chal));
            }
            other => panic!("expected SendFrame, got {other:?}"),
        }
    }

    #[test]
    fn ble_raw_auth_handles_interleaved_rcsp_and_coalesced_drain() {
        let host_r1 = [0x11u8; 16];
        let dev_r2 = [0x22u8; 16];
        let mut machine = BleAuthMachine::new(host_r1);
        let _ = machine.start();

        let mut dev_resp = vec![0x01];
        dev_resp.extend_from_slice(&auth_transform(&host_r1));
        let mut dev_chal = vec![0x00];
        dev_chal.extend_from_slice(&dev_r2);

        let unsolicited = RcspFrame::command(0x0E, 1, &[0x00, 0x01], false).encode();
        assert_eq!(
            machine.on_notify(&dev_resp[..5]).unwrap(),
            BleAuthAction::Continue
        );
        assert_eq!(
            machine.on_notify(&unsolicited).unwrap(),
            BleAuthAction::Continue
        );
        let mut rest = dev_resp[5..].to_vec();
        rest.extend_from_slice(&dev_chal);
        assert_eq!(
            machine.on_notify(&rest).unwrap(),
            BleAuthAction::SendRaw(BLE_PASS_TOKEN.to_vec())
        );
        let expected_reply = {
            let mut v = vec![0x01];
            v.extend_from_slice(&auth_transform(&dev_r2));
            v
        };
        assert_eq!(
            machine.on_notify(&[]).unwrap(),
            BleAuthAction::SendRaw(expected_reply)
        );
    }

    #[test]
    fn ble_raw_auth_does_not_skip_oversized_rcsp_header() {
        let host_r1 = [0x33u8; 16];
        let mut machine = BleAuthMachine::new(host_r1);
        let _ = machine.start();

        let malformed = [0xFE, 0xDC, 0xBA, 0x00, 0x0E, 0xFF, 0xFF];
        assert!(matches!(
            machine.on_notify(&malformed),
            Ok(BleAuthAction::Continue)
        ));
        assert!(machine.rcsp_pending_since.is_none());
        // Preserves non-RCSP bytes on oversized payload_len instead of blindly swallowing 7 bytes.
        assert_eq!(machine.rx_buf, malformed);
    }

    #[test]
    fn ble_raw_auth_verifies_terminator_on_fragmented_rcsp() {
        let host_r1 = [0x33u8; 16];
        let mut machine = BleAuthMachine::new(host_r1);
        let _ = machine.start();

        // Split header: FE DC BA 00 0E 00 04 (total_len = 12), followed by bad terminator 0x99.
        assert_eq!(
            machine.on_notify(&[0xFE, 0xDC, 0xBA, 0x00]).unwrap(),
            BleAuthAction::Continue
        );
        assert!(machine.rcsp_pending_since.is_some());
        let mut rest = vec![0x0E, 0x00, 0x04, 0xAA, 0xBB, 0xCC, 0xDD, 0x99];
        rest.extend_from_slice(&[0x01; 17]);
        // Must NOT silently swallow subsequent bytes as a valid RCSP frame; instead resyncs by 1 byte
        // and rejects the resulting 0xDC-prefixed packet as AuthFailed.
        assert!(machine.on_notify(&rest).is_err());
    }

    #[test]
    fn ble_raw_auth_strips_coalesced_rcsp_after_device_response() {
        let host_r1 = [0x44u8; 16];
        let dev_r2 = [0x55u8; 16];
        let mut machine = BleAuthMachine::new(host_r1);
        let _ = machine.start();

        let mut pkt = vec![0x01];
        pkt.extend_from_slice(&auth_transform(&host_r1));
        pkt.extend_from_slice(&RcspFrame::command(0x0E, 1, &[0x00, 0x01], false).encode());
        assert_eq!(
            machine.on_notify(&pkt).unwrap(),
            BleAuthAction::SendRaw(BLE_PASS_TOKEN.to_vec())
        );

        let mut chal = vec![0x00];
        chal.extend_from_slice(&dev_r2);
        let mut expected = vec![0x01];
        expected.extend_from_slice(&auth_transform(&dev_r2));
        assert_eq!(
            machine.on_notify(&chal).unwrap(),
            BleAuthAction::SendRaw(expected)
        );
    }

    #[test]
    fn spp_auth_enters_terminal_failed_state_after_rejection() {
        let mut m = SppAuthMachine::new([0x66u8; 16]);
        let start = m.start();
        let seq = start.command_sequence().unwrap();
        let bad_resp = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: vec![0x01, seq],
        };
        assert!(matches!(
            m.on_frame(&bad_resp),
            Ok(SppAuthAction::SendFrameAndFail { .. })
        ));
        assert!(matches!(
            m.on_frame(&bad_resp),
            Err(ProtocolError::AuthFailed(_))
        ));
    }

    #[test]
    fn ble_auth_strips_rcsp_coalesced_before_final_pass() {
        let mut m = BleAuthMachine::new([0x11; 16]);
        let _ = m.start();
        let mut r1_resp = vec![0x01];
        r1_resp.extend_from_slice(&auth_transform(&[0x11; 16]));
        assert!(matches!(
            m.on_notify(&r1_resp).unwrap(),
            BleAuthAction::SendRaw(_)
        ));
        let mut r2_pkt = vec![0x00];
        r2_pkt.extend_from_slice(&[0x22; 16]);
        // Coalesce an unsolicited RCSP frame directly after 0x00 || R2, followed by pass token
        let rcsp =
            RcspFrame::command(opcode::NOTIFY_DEVICE_CONFIG, 1, &[0x01, 0x02], false).encode();
        let mut combined = r2_pkt;
        combined.extend_from_slice(&rcsp);
        combined.extend_from_slice(&BLE_PASS_TOKEN);
        assert!(matches!(
            m.on_notify(&combined).unwrap(),
            BleAuthAction::SendRaw(_)
        ));
        assert_eq!(m.state, BleAuthState::WaitingFinalPass);
        // Next notify with empty slice should strip leading RCSP and accept pass token
        assert!(matches!(
            m.on_notify(&[]).unwrap(),
            BleAuthAction::Authenticated
        ));
    }

    #[test]
    fn spp_auth_transitions_to_failed_on_malformed_device_50() {
        let mut m = SppAuthMachine::new([0x33; 16]);
        let start = m.start();
        let seq = start.command_sequence().unwrap();
        // Send valid 0x50 response from device
        let mut resp_payload = vec![0x00, seq, 0x02];
        resp_payload.extend_from_slice(&auth_transform(&[0x33; 16]));
        let resp_frame = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: resp_payload,
        };
        assert!(matches!(
            m.on_frame(&resp_frame).unwrap(),
            SppAuthAction::SendFrame(_)
        ));
        assert_eq!(m.state, SppAuthState::AuthStageTarget);
        // Malformed device 0x50 command (too short)
        let bad_cmd = RcspFrame::command(opcode::AUTH_CHALLENGE, 1, &[0x02], true);
        assert!(m.on_frame(&bad_cmd).is_err());
        assert_eq!(m.state, SppAuthState::Failed);
    }

    #[test]
    fn ble_auth_take_remaining_bytes_preserves_trailing_partial_rcsp_in_rcsp_buf() {
        // Regression for B1: [unsolicited RCSP][BLE_PASS_TOKEN][partial post-auth RCSP]
        let r1 = [0x11u8; 16];
        let r2 = [0x22u8; 16];
        let mut m = BleAuthMachine::new(r1);
        let _ = m.start();

        let mut step1 = vec![0x01];
        step1.extend_from_slice(&auth_transform(&r1));
        assert!(matches!(
            m.on_notify(&step1).unwrap(),
            BleAuthAction::SendRaw(_)
        ));
        let mut step2 = vec![0x00];
        step2.extend_from_slice(&r2);
        assert!(matches!(
            m.on_notify(&step2).unwrap(),
            BleAuthAction::SendRaw(_)
        ));

        let unsolicited = RcspFrame::command(0x0E, 1, &[0x02, 0x00, 0x50], false).encode();
        let partial_post_auth = [0xFE, 0xDC, 0xBA, 0x84, 0x0E];
        let mut pkt = unsolicited;
        pkt.extend_from_slice(&BLE_PASS_TOKEN);
        pkt.extend_from_slice(&partial_post_auth);

        assert_eq!(m.on_notify(&pkt).unwrap(), BleAuthAction::Authenticated);
        assert_eq!(m.take_remaining_bytes(), partial_post_auth);
        assert_eq!(m.take_remaining_bytes(), [] as [u8; 0]);
    }

    #[test]
    fn ble_auth_failure_transitions_to_terminal_failed_state() {
        // Regression for B28
        let mut unstarted = BleAuthMachine::new([0x11; 16]);
        assert!(unstarted.on_notify(&[0x01]).is_err());

        let mut m = BleAuthMachine::new([0x11; 16]);
        let _ = m.start();
        // Wrong T(R1)
        let mut bad = vec![0x01];
        bad.extend_from_slice(&[0xFF; 16]);
        assert!(m.on_notify(&bad).is_err());
        assert_eq!(m.state, BleAuthState::Failed);
        // Subsequent valid notification must still fail.
        let mut valid = vec![0x01];
        valid.extend_from_slice(&auth_transform(&[0x11; 16]));
        assert!(m.on_notify(&valid).is_err());
        assert!(!m.is_authenticated());
    }

    #[test]
    fn spp_auth_handles_init_error_and_device_rejection_0x51() {
        let mut unstarted = SppAuthMachine::new([0x44; 16]);
        let dummy = RcspFrame::command(opcode::AUTH_CHALLENGE, 1, &[0x01], true);
        assert!(unstarted.on_frame(&dummy).is_err());

        let r1 = [0x44u8; 16];
        let r2 = [0x55u8; 16];
        let mut m = SppAuthMachine::new(r1);
        let start = m.start();
        let seq = start.command_sequence().unwrap();

        let mut resp_payload = vec![0x00, seq, 0x02];
        resp_payload.extend_from_slice(&auth_transform(&r1));
        let resp_frame = RcspFrame {
            flags: flags::RESPONSE,
            opcode: opcode::AUTH_CHALLENGE,
            payload: resp_payload,
        };
        assert!(matches!(
            m.on_frame(&resp_frame).unwrap(),
            SppAuthAction::SendFrame(_)
        ));

        // Device sends reverse challenge 0x50
        let mut dev_chal = vec![0x02];
        dev_chal.extend_from_slice(&r2);
        let dev_50 = RcspFrame::command(opcode::AUTH_CHALLENGE, 2, &dev_chal, true);
        assert!(matches!(
            m.on_frame(&dev_50).unwrap(),
            SppAuthAction::SendFrame(_)
        ));

        // Device rejects with 0x51 pairResult = 1
        let dev_reject = RcspFrame::command(opcode::AUTH_RESULT, 3, &[0x02, 0x01], true);
        assert!(matches!(
            m.on_frame(&dev_reject).unwrap(),
            SppAuthAction::SendFrameAndFail { .. }
        ));
        assert_eq!(m.state, SppAuthState::Failed);
    }
}
