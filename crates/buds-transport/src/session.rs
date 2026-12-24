//! Authenticated RCSP session controller.
//!
//! Supports both transports transparently:
//! - Primary: BLE GATT (`0xAF00`) with raw unframed mutual authentication.
//! - Fallback: Classic RFCOMM/SPP (`0xFD2D` -> Xiaomi SPP -> standard SPP) with RCSP `0x50`/`0x51`
//!   mutual authentication.
//!
//! Enforces every protocol safety invariant:
//! - Mutual authentication completes before any RCSP frame is sent.
//! - At most one in-flight command at a time, matched by `(opcode, sequence)` (2 s default timeout, 500 ms floor, up to 3 resends; 12 s for `0x51` auth).
//! - Read-before-write guard: refuses any `SET_DEVICE_CONFIG` (`0xF2`) unless that config ID
//!   (or its canonical read ID, e.g. `0x001E` for `0x001D`) was successfully read via `0xF3`.
//! - Automatically stops active Find Device ringing (config `0x0009`) during clean teardown.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use buds_protocol::DEFAULT_COMMAND_TIMEOUT_MS;
use buds_protocol::auth::{BleAuthAction, BleAuthMachine, SppAuthAction, SppAuthMachine};
use buds_protocol::commands::{
    RCSP_STATUS_OK, build_get_configs, build_get_run_info, build_get_target_info, build_set_config,
    build_set_find_device, build_set_noise_mode, build_set_wear_detection, config_id,
    encode_device_name, encode_device_time, parse_run_info, parse_status_report, parse_target_info,
    read_config_id_for,
};
use buds_protocol::frame::{FrameDecoder, RcspFrame, opcode};
use buds_protocol::models::{DeviceRunInfo, FindTarget, FitTestKind, NoiseMode, TargetInfo};
use buds_protocol::tlv::DeviceConfigTlv;
use tokio::sync::mpsc;

use crate::ble_gatt::BleGattLink;
use crate::spp_rfcomm::SppSessionLink;
use crate::{PairedDevice, SessionEvent, TransportError, TransportKind, parse_mac_from_device_id};

const CLOSE_FIND_STOP_TIMEOUT_MS: u64 = 400;
const UNSOLICITED_ACK_TIMEOUT_MS: u64 = 400;
const SPP_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// Timeout for outgoing `0x50` authentication challenge.
const SPP_AUTH_CHALLENGE_TIMEOUT: Duration = Duration::from_secs(2);
/// Timeout for outgoing `0x51` authentication result and mutual handshake stages.
const SPP_AUTH_RESULT_TIMEOUT: Duration = Duration::from_secs(12);
/// Delay after CCCD readiness before the first BLE raw auth write.
const BLE_AUTH_INITIAL_DELAY: Duration = Duration::from_millis(500);
/// Minimum response timeout floor (`max(500, timeout)`).
const COMMAND_MIN_TIMEOUT_MS: u64 = 500;
/// Resend the exact same packet up to 3 times before reporting a timeout error.
const RCSP_MAX_RESENDS: u8 = 3;

/// Process-wide monotonic RCSP `opCodeSn` counter (wraps `0..=255`, never reset on reconnect
/// so stale frames from prior sessions cannot collide).
static NEXT_OPCODE_SN: AtomicU8 = AtomicU8::new(0);

fn alloc_global_seq() -> u8 {
    NEXT_OPCODE_SN.fetch_add(1, Ordering::Relaxed)
}

struct PendingAuthCmd {
    encoded: Vec<u8>,
    opcode: u8,
    timeout: Duration,
    sent_at: tokio::time::Instant,
    resends: u8,
}

/// Generates a 16-byte random authentication challenge.
fn random_challenge() -> Result<[u8; 16], TransportError> {
    let mut challenge = [0u8; 16];
    getrandom::fill(&mut challenge).map_err(|e| TransportError::Platform(e.to_string()))?;
    Ok(challenge)
}

/// Runs a synchronous transport call using `tokio::task::block_in_place` on multi-threaded
/// runtimes and inline on `current_thread` runtimes (avoiding Tokio's `block_in_place` panic).
fn run_blocking<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let is_multi_thread = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if is_multi_thread {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

fn is_transient_ble_connect_err(err: &TransportError) -> bool {
    match err {
        TransportError::Timeout(_) => true,
        TransportError::GattStatus(status) => status == "Unreachable",
        _ => false,
    }
}

enum SessionLink {
    Ble(BleGattLink),
    Spp(SppSessionLink),
}

impl SessionLink {
    fn write_with_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
        run_blocking(|| match self {
            Self::Ble(link) => link.write_with_timeout(data, timeout),
            Self::Spp(link) => link.write_with_timeout(data, timeout),
        })
    }

    fn is_closed(&self) -> bool {
        match self {
            Self::Ble(link) => link.is_closed(),
            Self::Spp(link) => link.is_closed(),
        }
    }

    fn close(self) {
        run_blocking(|| match self {
            Self::Ble(link) => link.close(),
            Self::Spp(link) => link.close(),
        });
    }
}

/// Authenticated BLE GATT or Classic RFCOMM/SPP RCSP session.
pub struct BudsSession {
    link: SessionLink,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    decoder: FrameDecoder,
    verified_configs: HashSet<u16>,
    active_find_mask: u8,
    events_tx: mpsc::UnboundedSender<SessionEvent>,
}

impl std::fmt::Debug for BudsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BudsSession")
            .field("verified_configs_len", &self.verified_configs.len())
            .finish_non_exhaustive()
    }
}

impl BudsSession {
    /// Connects to a paired device preferring BLE GATT (`0xAF00`) and automatically falling back
    /// to Classic RFCOMM/SPP (`0xFD2D` -> Xiaomi SPP -> standard SPP).
    pub async fn connect_device(
        device: &PairedDevice,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<(Self, TargetInfo), TransportError> {
        // Prefer a live advertising BLE address when known, or fall back to the paired BLE ID.
        let mut ble_err = None;
        let mut ble_retried = false;
        if let Some(ble_addr) = device.ble_address {
            match Self::connect_ble_address_inner(ble_addr, events_tx.clone(), true).await {
                Ok(ready) => return Ok(ready),
                Err((err, did_retry)) => {
                    ble_retried |= did_retry;
                    tracing::warn!(%err, "BLE GATT connect by live address failed");
                    ble_err = Some(err);
                }
            }
        }
        let skip_dup_ble_id = device.ble_address.is_some()
            && device.ble_id.as_deref().and_then(parse_mac_from_device_id) == device.ble_address;
        if !skip_dup_ble_id && let Some(ble_id) = &device.ble_id {
            match Self::connect_ble_inner(ble_id, events_tx.clone(), !ble_retried).await {
                Ok(ready) => return Ok(ready),
                Err((err, _)) => {
                    tracing::warn!(%err, "BLE GATT connect by paired ID failed; trying Classic SPP fallback");
                    ble_err = Some(err);
                }
            }
        }

        if let Some(edr_addr) = device.edr_address {
            match Self::connect_spp(edr_addr, events_tx).await {
                Ok(ready) => return Ok(ready),
                Err(spp_err) => {
                    return if let Some(ble) = ble_err {
                        Err(TransportError::AllTransportsFailed {
                            ble: ble.to_string(),
                            spp: spp_err.to_string(),
                        })
                    } else {
                        Err(spp_err)
                    };
                }
            }
        }

        Err(ble_err.unwrap_or_else(|| {
            TransportError::Platform("device has neither BLE ID nor Bluetooth address".to_string())
        }))
    }

    /// Connects over BLE GATT (`0xAF00`), runs raw mutual authentication,
    /// queries `GET_TARGET_INFO`, and returns the ready session.
    pub async fn connect_ble(
        device_id: &str,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<(Self, TargetInfo), TransportError> {
        Self::connect_ble_inner(device_id, events_tx, true)
            .await
            .map_err(|(err, _)| err)
    }

    async fn connect_ble_inner(
        device_id: &str,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
        allow_retry: bool,
    ) -> Result<(Self, TargetInfo), (TransportError, bool)> {
        // Retry once on transient unreachable/timeout WinRT GATT connect failures.
        let dev_id = device_id.to_owned();
        let first = tokio::task::spawn_blocking(move || BleGattLink::connect_by_id(&dev_id))
            .await
            .map_err(|e| (TransportError::Platform(e.to_string()), false))?;
        let (link, rx, did_retry) = match first {
            Ok(ok) => (ok.0, ok.1, false),
            Err(err) if allow_retry && is_transient_ble_connect_err(&err) => {
                tracing::warn!(%err, "transient BLE GATT connect error; retrying once");
                tokio::time::sleep(Duration::from_millis(250)).await;
                let dev_id = device_id.to_owned();
                let second =
                    tokio::task::spawn_blocking(move || BleGattLink::connect_by_id(&dev_id))
                        .await
                        .map_err(|e| (TransportError::Platform(e.to_string()), true))?
                        .map_err(|e| (e, true))?;
                (second.0, second.1, true)
            }
            Err(err) => return Err((err, false)),
        };
        Self::finish_ble_handshake(link, rx, events_tx)
            .await
            .map_err(|e| (e, did_retry))
    }

    /// Connects over BLE GATT (`0xAF00`) directly to a live 48-bit BLE address.
    pub async fn connect_ble_address(
        ble_address: u64,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<(Self, TargetInfo), TransportError> {
        Self::connect_ble_address_inner(ble_address, events_tx, true)
            .await
            .map_err(|(err, _)| err)
    }

    async fn connect_ble_address_inner(
        ble_address: u64,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
        allow_retry: bool,
    ) -> Result<(Self, TargetInfo), (TransportError, bool)> {
        let first =
            tokio::task::spawn_blocking(move || BleGattLink::connect_by_address(ble_address))
                .await
                .map_err(|e| (TransportError::Platform(e.to_string()), false))?;
        let (link, rx, did_retry) = match first {
            Ok(ok) => (ok.0, ok.1, false),
            Err(err) if allow_retry && is_transient_ble_connect_err(&err) => {
                tracing::warn!(%err, "transient BLE GATT address connect error; retrying once");
                tokio::time::sleep(Duration::from_millis(250)).await;
                let second = tokio::task::spawn_blocking(move || {
                    BleGattLink::connect_by_address(ble_address)
                })
                .await
                .map_err(|e| (TransportError::Platform(e.to_string()), true))?
                .map_err(|e| (e, true))?;
                (second.0, second.1, true)
            }
            Err(err) => return Err((err, false)),
        };
        Self::finish_ble_handshake(link, rx, events_tx)
            .await
            .map_err(|e| (e, did_retry))
    }

    #[allow(clippy::too_many_lines)]
    async fn finish_ble_handshake(
        link: BleGattLink,
        mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<(Self, TargetInfo), TransportError> {
        let mut auth = BleAuthMachine::new(random_challenge()?);
        let mut first_msg = auth.start();

        // Wait 500 ms after CCCD readiness before the first BLE raw auth write,
        // then retry up to 3 attempts with a 3 s per-attempt timeout.
        tokio::time::sleep(BLE_AUTH_INITIAL_DELAY).await;
        let mut authenticated = false;
        let mut last_err: Option<TransportError> = None;
        for attempt in 1..=3 {
            if attempt > 1 {
                while rx.try_recv().is_ok() {}
            }
            if let Err(err) = run_blocking(|| link.write(&first_msg)) {
                last_err = Some(err);
                break;
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            let mut protocol_error = false;

            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    tracing::warn!(attempt, "BLE auth attempt timed out");
                    break;
                }
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Ok(Some(bytes)) => match auth.on_notify(&bytes) {
                        Ok(BleAuthAction::SendRaw(reply)) => {
                            if let Err(err) = run_blocking(|| link.write(&reply)) {
                                last_err = Some(err);
                                protocol_error = true;
                                break;
                            }
                        }
                        Ok(BleAuthAction::Continue) => {}
                        Ok(BleAuthAction::Authenticated) => {
                            authenticated = true;
                            break;
                        }
                        Err(err) => {
                            tracing::warn!(attempt, %err, "BLE auth packet rejected; retrying");
                            last_err = Some(TransportError::Protocol(err));
                            protocol_error = true;
                            break;
                        }
                    },
                    Ok(None) => {
                        run_blocking(|| link.close());
                        return Err(TransportError::Closed);
                    }
                    Err(_) => break,
                }
            }

            if authenticated {
                break;
            }
            // Only reuse the same challenge on a timeout if the device never replied to our
            // initial challenge; if it timed out mid-handshake (WaitingDeviceChallenge /
            // WaitingFinalPass) or hit a protocol error, reset with a fresh challenge.
            if (protocol_error || !auth.is_awaiting_initial_response())
                && let Ok(next_chal) = random_challenge()
            {
                auth = BleAuthMachine::new(next_chal);
            }
            first_msg = auth.start();
        }

        if !authenticated {
            run_blocking(|| link.close());
            return Err(last_err.unwrap_or(TransportError::Protocol(
                buds_protocol::ProtocolError::AuthFailed("exhausted 3 BLE auth attempts"),
            )));
        }

        let mut decoder = FrameDecoder::new();
        let trailing = auth.take_remaining_bytes();
        let initial_frames = if trailing.is_empty() {
            Vec::new()
        } else {
            decoder.push(&trailing).unwrap_or_default()
        };

        let mut session = Self {
            link: SessionLink::Ble(link),
            rx,
            decoder,
            verified_configs: HashSet::new(),
            active_find_mask: 0,
            events_tx,
        };
        for frame in initial_frames {
            if frame.is_command()
                && let Err(err) = session.handle_unsolicited(&frame)
            {
                session.close_quiet().await;
                return Err(err);
            }
        }

        let target_info = match session.read_target_info().await {
            Ok(info) => info,
            Err(err) => {
                session.close_quiet().await;
                return Err(err);
            }
        };
        let _ = session.events_tx.send(SessionEvent::Connected {
            transport: TransportKind::BleGatt,
            info: target_info.clone(),
        });
        Ok((session, target_info))
    }

    /// Connects over Classic RFCOMM/SPP, runs framed `0x50`/`0x51` mutual
    /// authentication, queries `GET_TARGET_INFO`, and returns the ready session.
    #[allow(clippy::too_many_lines)]
    pub async fn connect_spp(
        edr_addr: u64,
        events_tx: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<(Self, TargetInfo), TransportError> {
        let connect_fut = tokio::task::spawn_blocking(move || {
            SppSessionLink::connect(edr_addr, SPP_CONNECT_TIMEOUT)
        });
        // Give the outer timeout a small margin over the inner deadline so `SppSessionLink::connect`
        // always closes its WinRT handles deterministically before the outer guard fires.
        let outer_timeout = SPP_CONNECT_TIMEOUT + Duration::from_secs(2);
        let (mut link, mut rx) = tokio::time::timeout(outer_timeout, connect_fut)
            .await
            .map_err(|_| {
                TransportError::Timeout(
                    u64::try_from(SPP_CONNECT_TIMEOUT.as_millis()).unwrap_or(8_000),
                )
            })?
            .map_err(|e| TransportError::Platform(e.to_string()))??;

        // Reserve 2 monotonic sequence numbers for outgoing `0x50` and `0x51`.
        let start_seq = NEXT_OPCODE_SN.fetch_add(2, Ordering::Relaxed);
        let mut auth = SppAuthMachine::new_with_seq(random_challenge()?, start_seq);
        let mut decoder = FrameDecoder::new();
        let first_frame = auth.start();
        let first_encoded = first_frame.encode();

        if let Err(err) = run_blocking(|| link.write(&first_encoded)) {
            run_blocking(|| link.close());
            return Err(err);
        }

        let now = tokio::time::Instant::now();
        let mut pending_cmd: Option<PendingAuthCmd> = Some(PendingAuthCmd {
            encoded: first_encoded,
            opcode: first_frame.opcode,
            timeout: SPP_AUTH_CHALLENGE_TIMEOUT,
            sent_at: now,
            resends: 0,
        });
        let mut stage_deadline = now + SPP_AUTH_RESULT_TIMEOUT;
        let mut authenticated = false;
        let mut auth_err: Option<TransportError> = None;
        let mut trailing_frames: Vec<RcspFrame> = Vec::new();

        loop {
            let now = tokio::time::Instant::now();
            let next_deadline = match &pending_cmd {
                Some(cmd) => (cmd.sent_at + cmd.timeout).min(stage_deadline),
                None => stage_deadline,
            };
            let wait_limit = next_deadline.saturating_duration_since(now);

            match tokio::time::timeout(wait_limit, rx.recv()).await {
                Ok(Some(chunk)) => {
                    let frames = match decoder.push(&chunk) {
                        Ok(f) => f,
                        Err(err) => {
                            tracing::warn!(%err, "SPP auth frame decode error");
                            auth_err = Some(TransportError::Protocol(err));
                            break;
                        }
                    };
                    let mut frame_iter = frames.into_iter();
                    while let Some(frame) = frame_iter.next() {
                        match auth.on_frame(&frame) {
                            Ok(SppAuthAction::SendFrame(reply)) => {
                                let encoded = reply.encode();
                                if let Err(err) = run_blocking(|| link.write(&encoded)) {
                                    auth_err = Some(err);
                                    break;
                                }
                                let sent_now = tokio::time::Instant::now();
                                stage_deadline = sent_now + SPP_AUTH_RESULT_TIMEOUT;
                                if reply.is_command() {
                                    // `0x51` uses a 12 000 ms timeout with same-packet resends.
                                    pending_cmd = Some(PendingAuthCmd {
                                        encoded,
                                        opcode: reply.opcode,
                                        timeout: SPP_AUTH_RESULT_TIMEOUT,
                                        sent_at: sent_now,
                                        resends: 0,
                                    });
                                } else {
                                    // Device already moved on to reverse `0x50` challenge; no
                                    // longer need to resend our `0x51` command.
                                    pending_cmd = None;
                                }
                            }
                            Ok(SppAuthAction::SendFrameAndFail {
                                frame: reply,
                                reason,
                            }) => {
                                // Transmit `0x51 pairResult=1` (or `0x51` ACK), then close channel.
                                let _ = run_blocking(|| {
                                    link.write_with_timeout(
                                        &reply.encode(),
                                        Duration::from_millis(UNSOLICITED_ACK_TIMEOUT_MS),
                                    )
                                });
                                let error = buds_protocol::ProtocolError::AuthFailed(reason);
                                tracing::warn!(%error, "SPP auth rejected; closing channel");
                                auth_err = Some(TransportError::Protocol(error));
                                break;
                            }
                            Ok(SppAuthAction::Continue) => {
                                if !auth.is_awaiting_result_ack()
                                    && pending_cmd
                                        .as_ref()
                                        .is_some_and(|c| c.opcode == opcode::AUTH_RESULT)
                                {
                                    pending_cmd = None;
                                }
                            }
                            Ok(SppAuthAction::Authenticated(reply)) => {
                                if let Some(ack) = reply {
                                    let _ = run_blocking(|| {
                                        link.write_with_timeout(
                                            &ack.encode(),
                                            Duration::from_millis(UNSOLICITED_ACK_TIMEOUT_MS),
                                        )
                                    });
                                }
                                authenticated = true;
                                trailing_frames.extend(frame_iter);
                                break;
                            }
                            Err(err) => {
                                tracing::warn!(%err, "SPP auth failed; closing channel");
                                auth_err = Some(TransportError::Protocol(err));
                                break;
                            }
                        }
                    }
                    if authenticated || auth_err.is_some() {
                        break;
                    }
                }
                Ok(None) => {
                    run_blocking(|| link.close());
                    return Err(TransportError::Closed);
                }
                Err(_) => {
                    let now = tokio::time::Instant::now();
                    if let Some(cmd) = pending_cmd.as_mut()
                        && now >= cmd.sent_at + cmd.timeout
                    {
                        if cmd.resends < RCSP_MAX_RESENDS {
                            // Resend the exact same packet (same opCodeSn and R1) up to 3 times
                            // before reporting a timeout error.
                            cmd.resends += 1;
                            cmd.sent_at = now;
                            stage_deadline = now + cmd.timeout;
                            tracing::warn!(
                                opcode = format_args!("{:#04x}", cmd.opcode),
                                resend = cmd.resends,
                                "SPP auth command timed out; resending same packet"
                            );
                            if let Err(err) = run_blocking(|| link.write(&cmd.encoded)) {
                                auth_err = Some(err);
                                break;
                            }
                            continue;
                        }
                        tracing::warn!(
                            opcode = format_args!("{:#04x}", cmd.opcode),
                            "SPP auth command exhausted 3 resends; closing channel"
                        );
                        auth_err = Some(TransportError::Protocol(
                            buds_protocol::ProtocolError::AuthFailed(
                                "SPP auth timed out after 3 retries",
                            ),
                        ));
                        break;
                    }
                    tracing::warn!("SPP auth stage timed out; closing channel");
                    auth_err = Some(TransportError::Protocol(
                        buds_protocol::ProtocolError::AuthFailed("SPP auth stage timed out"),
                    ));
                    break;
                }
            }
        }

        if !authenticated {
            run_blocking(|| link.close());
            return Err(auth_err.unwrap_or(TransportError::Protocol(
                buds_protocol::ProtocolError::AuthFailed("SPP auth failed"),
            )));
        }

        let mut session = Self {
            link: SessionLink::Spp(link),
            rx,
            decoder,
            verified_configs: HashSet::new(),
            active_find_mask: 0,
            events_tx,
        };

        for frame in trailing_frames {
            if frame.is_command()
                && let Err(err) = session.handle_unsolicited(&frame)
            {
                session.close_quiet().await;
                return Err(err);
            }
        }

        let target_info = match session.read_target_info().await {
            Ok(info) => info,
            Err(err) => {
                session.close_quiet().await;
                return Err(err);
            }
        };
        let _ = session.events_tx.send(SessionEvent::Connected {
            transport: TransportKind::SppRfcomm,
            info: target_info.clone(),
        });
        Ok((session, target_info))
    }

    async fn exchange(&mut self, frame: RcspFrame) -> Result<RcspFrame, TransportError> {
        self.exchange_with_timeout(frame, DEFAULT_COMMAND_TIMEOUT_MS)
            .await
    }

    async fn exchange_once(
        &mut self,
        frame: RcspFrame,
        timeout_ms: u64,
    ) -> Result<RcspFrame, TransportError> {
        self.exchange_inner(frame, timeout_ms.max(1), 0).await
    }

    async fn exchange_with_timeout(
        &mut self,
        frame: RcspFrame,
        timeout_ms: u64,
    ) -> Result<RcspFrame, TransportError> {
        // Enforce 500 ms minimum timeout and resend the exact same packet
        // (preserving opCodeSn and payload) up to 3 times on timeout before failing.
        self.exchange_inner(
            frame,
            timeout_ms.max(COMMAND_MIN_TIMEOUT_MS),
            RCSP_MAX_RESENDS,
        )
        .await
    }

    /// Returns `true` if the underlying transport link has been poisoned or closed.
    pub fn is_closed(&self) -> bool {
        self.link.is_closed()
    }

    async fn exchange_inner(
        &mut self,
        frame: RcspFrame,
        effective_ms: u64,
        max_resends: u8,
    ) -> Result<RcspFrame, TransportError> {
        let expected_opcode = frame.opcode;
        let expected_seq = frame.command_sequence();
        let encoded = frame.try_encode()?;

        for resend in 0..=max_resends {
            if resend > 0 {
                tracing::debug!(
                    opcode = format_args!("{expected_opcode:#04x}"),
                    resend,
                    "RCSP command timed out; resending same packet"
                );
            }
            let deadline = tokio::time::Instant::now() + Duration::from_millis(effective_ms);
            self.link
                .write_with_timeout(&encoded, Duration::from_millis(effective_ms))?;

            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let chunk = match tokio::time::timeout(remaining, self.rx.recv()).await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => return Err(TransportError::Closed),
                    Err(_) => break,
                };

                let mut matched: Option<Result<RcspFrame, TransportError>> = None;
                for incoming in self.decoder.push(&chunk)? {
                    if incoming.is_command() {
                        self.handle_unsolicited(&incoming)?;
                        continue;
                    }
                    if matched.is_none()
                        && incoming.opcode == expected_opcode
                        && incoming.response_sequence() == expected_seq
                    {
                        matched = Some(match incoming.response_status() {
                            Some(RCSP_STATUS_OK) => Ok(incoming),
                            Some(status) => Err(TransportError::RcspStatus {
                                status,
                                params: incoming.response_params().to_vec(),
                            }),
                            None => Err(TransportError::Platform(
                                "device returned empty RCSP response status".to_string(),
                            )),
                        });
                    }
                }
                if let Some(result) = matched {
                    return result;
                }
            }
        }

        Err(TransportError::Timeout(effective_ms))
    }

    fn handle_unsolicited(&mut self, frame: &RcspFrame) -> Result<(), TransportError> {
        let mut ack_err: Option<TransportError> = None;
        if frame.requires_response()
            && let Some(seq) = frame.command_sequence()
        {
            let ack = RcspFrame::ack_response(frame.opcode, seq);
            if let Err(err) = self.link.write_with_timeout(
                &ack.encode(),
                Duration::from_millis(UNSOLICITED_ACK_TIMEOUT_MS),
            ) {
                tracing::debug!(%err, "failed to write unsolicited RCSP ACK");
                if self.link.is_closed() || matches!(err, TransportError::Closed) {
                    ack_err = Some(err);
                }
            }
        }

        match frame.opcode {
            opcode::REPORT_DEVICE_STATUS => {
                if let Ok(report) = parse_status_report(frame.command_params()) {
                    if let Some(bat) = report.battery {
                        let _ = self.events_tx.send(SessionEvent::BatteryUpdated(bat));
                    }
                    if let Some(mode) = report.noise_mode {
                        let _ = self.events_tx.send(SessionEvent::NoiseModeUpdated(mode));
                    }
                }
            }
            opcode::NOTIFY_DEVICE_CONFIG => {
                if let Ok(tlvs) = DeviceConfigTlv::decode_all(frame.command_params()) {
                    for tlv in tlvs {
                        if !tlv.value.is_empty() {
                            self.verified_configs.insert(tlv.config_id);
                        }
                        if tlv.config_id == config_id::FIND_DEVICE && tlv.value.first() == Some(&0)
                        {
                            match tlv.value.get(1).copied() {
                                Some(1) => self.active_find_mask &= !0b01,
                                Some(2) => self.active_find_mask &= !0b10,
                                _ => self.active_find_mask = 0,
                            }
                        }
                        let _ = self.events_tx.send(SessionEvent::ConfigNotified {
                            config_id: tlv.config_id,
                            value: tlv.value,
                        });
                    }
                }
            }
            _ => {}
        }
        if let Some(err) = ack_err {
            return Err(err);
        }
        Ok(())
    }

    /// Waits for and processes the next unsolicited incoming chunk (`0x0E` battery/ANC or `0xF4`
    /// config notifications) while the session is idle. Cancel-safe for use inside `tokio::select!`.
    pub async fn recv_unsolicited(&mut self) -> Result<(), TransportError> {
        let chunk = self.rx.recv().await.ok_or(TransportError::Closed)?;
        for incoming in self.decoder.push(&chunk)? {
            if incoming.is_command() {
                self.handle_unsolicited(&incoming)?;
            }
        }
        Ok(())
    }

    pub async fn read_target_info(&mut self) -> Result<TargetInfo, TransportError> {
        let seq = alloc_global_seq();
        let resp = self.exchange(build_get_target_info(seq)).await?;
        let info = parse_target_info(resp.response_params())?;
        if let Some(bat) = info.battery {
            let _ = self.events_tx.send(SessionEvent::BatteryUpdated(bat));
        }
        Ok(info)
    }

    /// Queries `GET_DEVICE_RUN_INFO` (`0x09`) to sync live runtime fields (including In-ear
    /// detection `autoplay_status` tag `0x0A` and `anc_status` tag `0x09`).
    pub async fn read_run_info(&mut self) -> Result<DeviceRunInfo, TransportError> {
        let seq = alloc_global_seq();
        let resp = self.exchange(build_get_run_info(seq)).await?;
        Ok(parse_run_info(resp.response_params())?)
    }

    /// Reads one or more config IDs (`0xF3`) and marks every returned ID as read-verified.
    pub async fn read_configs(
        &mut self,
        ids: &[u16],
    ) -> Result<Vec<DeviceConfigTlv>, TransportError> {
        let seq = alloc_global_seq();
        let resp = self.exchange(build_get_configs(seq, ids)).await?;
        let tlvs = DeviceConfigTlv::decode_all(resp.response_params())?;
        for tlv in &tlvs {
            if !tlv.value.is_empty() {
                self.verified_configs.insert(tlv.config_id);
            }
        }
        Ok(tlvs)
    }

    /// Reads one or more config IDs (`0xF3`) once with an explicit bounded timeout.
    pub async fn read_configs_with_timeout(
        &mut self,
        ids: &[u16],
        timeout_ms: u64,
    ) -> Result<Vec<DeviceConfigTlv>, TransportError> {
        let seq = alloc_global_seq();
        let resp = self
            .exchange_once(build_get_configs(seq, ids), timeout_ms)
            .await?;
        let tlvs = DeviceConfigTlv::decode_all(resp.response_params())?;
        for tlv in &tlvs {
            if !tlv.value.is_empty() {
                self.verified_configs.insert(tlv.config_id);
            }
        }
        Ok(tlvs)
    }

    /// Guarded config write (`0xF2`): requires the config ID (or its canonical read ID, such as
    /// `0x001E` for `0x001D`) to be both in the protocol allowlist AND previously read on this device.
    pub async fn write_verified_config(
        &mut self,
        config_id: u16,
        value: Vec<u8>,
    ) -> Result<(), TransportError> {
        if !self.is_config_verified(config_id) {
            return Err(TransportError::ConfigNotVerifiedByRead(config_id));
        }
        let seq = alloc_global_seq();
        let frame = build_set_config(seq, config_id, value)?;
        let _ = self.exchange(frame).await?;
        Ok(())
    }

    /// Starts (`[0x01]`) or stops (`[0x00]`) the fit test (`0x0005` for `3003`
    /// `EarTip`, or `0x003C` for `3013` `EarCanal`).
    pub async fn set_ear_fit_test(
        &mut self,
        kind: FitTestKind,
        start: bool,
    ) -> Result<(), TransportError> {
        let cfg_id = kind.control_config_id();
        let seq = alloc_global_seq();
        let frame = build_set_config(seq, cfg_id, vec![u8::from(start)])?;
        let _ = self.exchange(frame).await?;
        Ok(())
    }

    /// Starts or stops the fit test once with an explicit bounded timeout.
    pub async fn set_ear_fit_test_with_timeout(
        &mut self,
        kind: FitTestKind,
        start: bool,
        timeout_ms: u64,
    ) -> Result<(), TransportError> {
        let cfg_id = kind.control_config_id();
        let seq = alloc_global_seq();
        let frame = build_set_config(seq, cfg_id, vec![u8::from(start)])?;
        let _ = self.exchange_once(frame, timeout_ms).await?;
        Ok(())
    }

    /// Writes the Bluetooth device broadcast name (`SET_DEVICE_CONFIG(0x0008)`).
    ///
    /// Sent write-only (without a prior `GET 0x0008`) because Redmi Buds 8 Pro (`P76` FW `3.2.2.6`)
    /// has a firmware heap-corruption bug in `GET 0x0008` (`0x0c19ea78` calls `free()` on a static
    /// NV flash pointer), and the official Xiaomi Earbuds app never queries `GET 0x0008`.
    pub async fn set_device_name(&mut self, name: &str) -> Result<(), TransportError> {
        let payload = encode_device_name(name)?;
        let seq = alloc_global_seq();
        let frame = build_set_config(seq, config_id::DEVICE_NAME, payload)?;
        let _ = self.exchange(frame).await?;
        Ok(())
    }

    /// Returns `true` if `config_id` (or its canonical read ID) was read-verified on this session.
    pub fn is_config_verified(&self, config_id: u16) -> bool {
        let read_id = read_config_id_for(config_id);
        self.verified_configs.contains(&config_id) || self.verified_configs.contains(&read_id)
    }

    /// Sets Off / ANC / Transparency via `SET_TARGET_INFO` vendor type `0x04`.
    pub async fn set_noise_mode(&mut self, mode: NoiseMode) -> Result<(), TransportError> {
        let seq = alloc_global_seq();
        let _ = self.exchange(build_set_noise_mode(seq, mode)).await?;
        Ok(())
    }

    pub async fn set_noise_level(
        &mut self,
        mode: NoiseMode,
        level: u8,
    ) -> Result<(), TransportError> {
        self.write_verified_config(config_id::NOISE_LEVEL, vec![mode as u8, level])
            .await
    }

    /// Synchronizes host Unix clock (`0x0028`, write-only `DeviceConfigTime`) on connect.
    pub async fn sync_device_time(&mut self, unix_secs: u32) -> Result<(), TransportError> {
        let seq = alloc_global_seq();
        let frame = build_set_config(seq, config_id::DEVICE_TIME, encode_device_time(unix_secs))?;
        let _ = self.exchange(frame).await?;
        Ok(())
    }

    /// Sets wear detection via inverted `SET_TARGET_INFO` vendor type `0x06`.
    pub async fn set_wear_detection(&mut self, enabled: bool) -> Result<(), TransportError> {
        let seq = alloc_global_seq();
        let _ = self
            .exchange(build_set_wear_detection(seq, enabled))
            .await?;
        Ok(())
    }

    fn find_target_bits(target: FindTarget) -> u8 {
        match target {
            FindTarget::Left => 0b01,
            FindTarget::Right => 0b10,
            FindTarget::Both => 0b11,
        }
    }

    /// Starts or stops Find Device (config `0x0009`) and remembers active ring state for teardown stop.
    pub async fn set_find_device(
        &mut self,
        ringing: bool,
        target: FindTarget,
    ) -> Result<(), TransportError> {
        let bits = Self::find_target_bits(target);
        let prev_mask = self.active_find_mask;
        if ringing {
            // Mark optimistically before transmit so a timeout after the buds already started
            // ringing still sends a stop on teardown.
            self.active_find_mask |= bits;
        }
        let seq = alloc_global_seq();
        let res = self
            .exchange(build_set_find_device(seq, ringing, target))
            .await;
        match res {
            Ok(_) => {
                if !ringing {
                    self.active_find_mask &= !bits;
                }
                Ok(())
            }
            Err(err) => {
                if ringing && !matches!(err, TransportError::Timeout(_)) {
                    self.active_find_mask = prev_mask;
                }
                Err(err)
            }
        }
    }

    /// Tears down the session cleanly, stopping any active Find ring before closing transport.
    pub async fn close_quiet(mut self) {
        let mask = std::mem::take(&mut self.active_find_mask);
        let stop_target = match mask {
            0b01 => Some(FindTarget::Left),
            0b10 => Some(FindTarget::Right),
            0b11 => Some(FindTarget::Both),
            _ => None,
        };
        if let Some(target) = stop_target {
            let seq = alloc_global_seq();
            let _ = self
                .exchange_once(
                    build_set_find_device(seq, false, target),
                    CLOSE_FIND_STOP_TIMEOUT_MS,
                )
                .await;
        }
        self.link.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_blocking_works_on_multi_thread_and_current_thread_runtimes() {
        let mt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let mt_val = mt.block_on(async { run_blocking(|| 42u32) });
        assert_eq!(mt_val, 42);

        let ct = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ct_val = ct.block_on(async { run_blocking(|| 99u32) });
        assert_eq!(ct_val, 99);
    }

    #[test]
    fn transient_ble_connect_err_excludes_deterministic_failures() {
        assert!(is_transient_ble_connect_err(&TransportError::Timeout(
            2_000
        )));
        assert!(is_transient_ble_connect_err(&TransportError::GattStatus(
            "Unreachable".to_string()
        )));
        assert!(!is_transient_ble_connect_err(&TransportError::GattStatus(
            "AccessDenied".to_string()
        )));
        assert!(!is_transient_ble_connect_err(&TransportError::GattStatus(
            "ProtocolError".to_string()
        )));
        assert!(!is_transient_ble_connect_err(&TransportError::Platform(
            "invalid device id".to_string()
        )));
    }
}
