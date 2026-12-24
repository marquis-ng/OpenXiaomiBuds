//! Windows `WinRT` SDP-backed Bluetooth Classic RFCOMM/SPP fallback.
//!
//! Uses `BluetoothDevice::GetRfcommServicesWithCacheModeAsync(Uncached)` to inspect the device's
//! actual SDP RFCOMM service records, selects the first matching UUID in the spec fallback order
//! (`0xFD2D` -> Xiaomi SPP -> standard SPP), and opens an encrypted `StreamSocket` without raw Winsock2
//! port-binding conflicts (`WSAEADDRINUSE 10048`).

use std::time::Duration;

use tokio::sync::mpsc;

use crate::TransportError;

#[cfg(windows)]
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Active channel-backed Classic RFCOMM/SPP session link.
#[non_exhaustive]
pub struct SppSessionLink {
    #[cfg(windows)]
    inner: win_impl::WinSppLink,
    pub uuid_used: u128,
}

impl std::fmt::Debug for SppSessionLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SppSessionLink")
            .field("uuid_used", &format_args!("{:032X}", self.uuid_used))
            .finish_non_exhaustive()
    }
}

impl SppSessionLink {
    /// Discovers SDP RFCOMM services on `edr_addr`, connects to the first matching spec UUID
    /// via `WinRT` `StreamSocket`, and spawns a background reader pushing incoming bytes to `rx`.
    #[cfg(not(windows))]
    pub fn connect(
        _edr_addr: u64,
        _timeout: Duration,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn connect(
        edr_addr: u64,
        timeout: Duration,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), TransportError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (inner, uuid_used) = win_impl::WinSppLink::connect(edr_addr, timeout, tx)?;
        Ok((Self { inner, uuid_used }, rx))
    }

    #[cfg(not(windows))]
    pub fn write(&mut self, _data: &[u8]) -> Result<(), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn write(&mut self, data: &[u8]) -> Result<(), TransportError> {
        self.write_with_timeout(data, DEFAULT_WRITE_TIMEOUT)
    }

    #[cfg(not(windows))]
    pub fn write_with_timeout(
        &mut self,
        _data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        Err(TransportError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub fn write_with_timeout(
        &mut self,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        self.inner.write_with_timeout(data, timeout)
    }

    #[cfg(not(windows))]
    pub fn is_closed(&self) -> bool {
        true
    }

    #[cfg(windows)]
    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }

    #[cfg(not(windows))]
    pub fn close(self) {}

    #[cfg(windows)]
    pub fn close(self) {
        self.inner.close();
    }
}

#[cfg(windows)]
mod win_impl {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use buds_protocol::UUID_SPP_FALLBACK_ORDER;
    use tokio::sync::mpsc;
    use windows::Devices::Bluetooth::Rfcomm::RfcommDeviceService;
    use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice};
    use windows::Foundation::{AsyncOperationCompletedHandler, IAsyncInfo, IAsyncOperation};
    use windows::Networking::Sockets::{SocketProtectionLevel, StreamSocket};
    use windows::Storage::Streams::{DataReader, DataWriter, InputStreamOptions};
    use windows_core::{GUID, Interface};

    use crate::TransportError;
    use crate::winrt_async::{await_action_with_timeout, await_op_with_timeout};

    pub struct WinSppLink {
        device: BluetoothDevice,
        service: RfcommDeviceService,
        socket: StreamSocket,
        writer: DataWriter,
        stop: Arc<AtomicBool>,
        cancel_signal: Arc<(Mutex<bool>, Condvar)>,
        reader_exited: Arc<(Mutex<bool>, Condvar)>,
        reader_thread: Option<JoinHandle<()>>,
        poisoned: Arc<AtomicBool>,
        closed: bool,
    }

    impl WinSppLink {
        #[allow(clippy::too_many_lines)]
        pub fn connect(
            edr_addr: u64,
            timeout: Duration,
            incoming_tx: mpsc::UnboundedSender<Vec<u8>>,
        ) -> Result<(Self, u128), TransportError> {
            let _ = windows_core::init_mta();
            let deadline = Instant::now() + timeout;
            let device_op = BluetoothDevice::FromBluetoothAddressAsync(edr_addr)
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            let device = await_op_with_timeout(
                &device_op,
                deadline.saturating_duration_since(Instant::now()),
            )?;

            // Perform a fresh uncached SDP lookup of all RFCOMM services on the device.
            let sdp_op = device
                .GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
                .inspect_err(|_| {
                    let _ = device.Close();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            let result =
                await_op_with_timeout(&sdp_op, deadline.saturating_duration_since(Instant::now()))
                    .inspect_err(|_| {
                        let _ = device.Close();
                    })?;

            let services = result
                .Services()
                .inspect_err(|_| {
                    let _ = device.Close();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;

            let mut discovered: Vec<(GUID, RfcommDeviceService)> = Vec::new();
            for svc in services {
                if let Ok(svc_id) = svc.ServiceId()
                    && let Ok(uuid) = svc_id.Uuid()
                {
                    discovered.push((uuid, svc));
                } else {
                    let _ = svc.Close();
                }
            }

            let mut candidates: Vec<(u128, RfcommDeviceService)> = Vec::new();
            for &candidate in &UUID_SPP_FALLBACK_ORDER {
                let target_guid = GUID::from_u128(candidate);
                while let Some(pos) = discovered.iter().position(|(g, _)| *g == target_guid) {
                    let (_, svc) = discovered.remove(pos);
                    candidates.push((candidate, svc));
                }
            }

            // Close all non-matching RFCOMM service handles immediately.
            let seen_names: Vec<String> = discovered
                .iter()
                .map(|(g, _)| crate::format_guid(*g))
                .collect();
            for (_, svc) in discovered {
                let _ = svc.Close();
            }

            if candidates.is_empty() {
                let _ = device.Close();
                let detail = if seen_names.is_empty() {
                    "no RFCOMM SDP services advertised".to_string()
                } else {
                    format!("SDP RFCOMM services present: {}", seen_names.join(", "))
                };
                return Err(TransportError::ControlServiceNotFound(detail));
            }

            let mut connected: Option<(u128, RfcommDeviceService, StreamSocket)> = None;
            let mut last_err: Option<String> = None;
            let mut iter = candidates.into_iter();
            for (uuid_cand, svc) in iter.by_ref() {
                let host = match svc.ConnectionHostName() {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = svc.Close();
                        last_err = Some(e.to_string());
                        continue;
                    }
                };
                let svc_name = match svc.ConnectionServiceName() {
                    Ok(n) => n,
                    Err(e) => {
                        let _ = svc.Close();
                        last_err = Some(e.to_string());
                        continue;
                    }
                };
                let sock = match StreamSocket::new() {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = svc.Close();
                        last_err = Some(e.to_string());
                        continue;
                    }
                };
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let _ = sock.Close();
                    let _ = svc.Close();
                    last_err = Some("RFCOMM connect timed out".to_string());
                    break;
                }
                // Use encrypted RFCOMM (AllowNullAuthentication for broad Xiaomi firmware compatibility).
                let res = sock
                    .ConnectWithProtectionLevelAsync(
                        &host,
                        &svc_name,
                        SocketProtectionLevel::BluetoothEncryptionAllowNullAuthentication,
                    )
                    .map_err(|e| TransportError::Platform(e.to_string()))
                    .and_then(|op| await_action_with_timeout(&op, remaining));
                match res {
                    Ok(()) => {
                        connected = Some((uuid_cand, svc, sock));
                        break;
                    }
                    Err(err) => {
                        let _ = sock.Close();
                        let _ = svc.Close();
                        last_err = Some(format!(
                            "RFCOMM connect to {} failed: {err}",
                            crate::format_guid(GUID::from_u128(uuid_cand))
                        ));
                    }
                }
            }
            for (_, unused) in iter {
                let _ = unused.Close();
            }

            let Some((uuid_used, service, socket)) = connected else {
                let _ = device.Close();
                return Err(TransportError::Platform(
                    last_err.unwrap_or_else(|| "RFCOMM connect failed".to_string()),
                ));
            };

            let close_all = || {
                let _ = socket.Close();
                let _ = service.Close();
                let _ = device.Close();
            };

            let output = socket
                .OutputStream()
                .inspect_err(|_| close_all())
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            let writer = DataWriter::CreateDataWriter(&output)
                .inspect_err(|_| close_all())
                .map_err(|e| TransportError::Platform(e.to_string()))?;

            let input = socket
                .InputStream()
                .inspect_err(|_| {
                    let _ = writer.Close();
                    close_all();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            let reader = DataReader::CreateDataReader(&input)
                .inspect_err(|_| {
                    let _ = writer.Close();
                    close_all();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;
            reader
                .SetInputStreamOptions(InputStreamOptions::Partial)
                .inspect_err(|_| {
                    let _ = reader.Close();
                    let _ = writer.Close();
                    close_all();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;

            let stop = Arc::new(AtomicBool::new(false));
            let reader_stop = Arc::clone(&stop);
            let poisoned = Arc::new(AtomicBool::new(false));
            let reader_poisoned = Arc::clone(&poisoned);
            let cancel_signal = Arc::new((Mutex::new(false), Condvar::new()));
            let reader_signal = Arc::clone(&cancel_signal);
            let reader_exited = Arc::new((Mutex::new(false), Condvar::new()));
            let reader_exited_cb = Arc::clone(&reader_exited);
            let reader_on_err = reader.clone();
            let reader_thread = std::thread::Builder::new()
                .name("buds-winrt-spp-reader".into())
                .spawn(move || {
                    struct ExitSignal(Arc<(Mutex<bool>, Condvar)>);
                    impl Drop for ExitSignal {
                        fn drop(&mut self) {
                            let (lock, cvar) = &*self.0;
                            let mut exited = lock
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            *exited = true;
                            cvar.notify_all();
                        }
                    }
                    let _exit_signal = ExitSignal(reader_exited_cb);
                    let _ = windows_core::init_mta();
                    while !reader_stop.load(Ordering::SeqCst) {
                        let Ok(load_op) = reader.LoadAsync(1024) else {
                            break;
                        };
                        let Ok(op) = load_op.cast::<IAsyncOperation<u32>>() else {
                            break;
                        };
                        let done = Arc::new(AtomicBool::new(false));
                        let done_cb = Arc::clone(&done);
                        let sig_cb = Arc::clone(&reader_signal);
                        let handler = AsyncOperationCompletedHandler::<u32>::new(move |_, _| {
                            done_cb.store(true, Ordering::SeqCst);
                            let (lock, cvar) = &*sig_cb;
                            if let Ok(_guard) = lock.lock() {
                                cvar.notify_all();
                            }
                            Ok(())
                        });
                        if op.SetCompleted(&handler).is_err() {
                            if let Ok(info) = op.cast::<IAsyncInfo>() {
                                let _ = info.Cancel();
                            }
                            break;
                        }
                        {
                            let (lock, cvar) = &*reader_signal;
                            if let Ok(mut stopped) = lock.lock() {
                                while !done.load(Ordering::SeqCst) && !*stopped {
                                    match cvar.wait(stopped) {
                                        Ok(g) => stopped = g,
                                        Err(e) => stopped = e.into_inner(),
                                    }
                                }
                            }
                        }
                        if !done.load(Ordering::SeqCst) {
                            if let Ok(info) = op.cast::<IAsyncInfo>() {
                                let _ = info.Cancel();
                            }
                            break;
                        }
                        match op.GetResults() {
                            Ok(n) if n > 0 => {
                                let mut buf = vec![0u8; n as usize];
                                if reader.ReadBytes(&mut buf).is_err() {
                                    break;
                                }
                                if incoming_tx.send(buf).is_err() {
                                    break;
                                }
                            }
                            Ok(_) | Err(_) => break,
                        }
                    }
                    reader_poisoned.store(true, Ordering::SeqCst);
                    let _ = reader.Close();
                })
                .inspect_err(|_| {
                    let _ = reader_on_err.Close();
                    let _ = writer.Close();
                    close_all();
                })
                .map_err(|e| TransportError::Platform(e.to_string()))?;

            Ok((
                Self {
                    device,
                    service,
                    socket,
                    writer,
                    stop,
                    cancel_signal,
                    reader_exited,
                    reader_thread: Some(reader_thread),
                    poisoned,
                    closed: false,
                },
                uuid_used,
            ))
        }

        pub fn is_closed(&self) -> bool {
            self.closed || self.poisoned.load(Ordering::SeqCst)
        }

        pub fn write_with_timeout(
            &mut self,
            data: &[u8],
            timeout: Duration,
        ) -> Result<(), TransportError> {
            if self.poisoned.load(Ordering::SeqCst) {
                return Err(TransportError::Closed);
            }
            if let Err(e) = self.writer.WriteBytes(data) {
                self.poisoned.store(true, Ordering::SeqCst);
                return Err(TransportError::Platform(e.to_string()));
            }
            let store_op = match self.writer.StoreAsync() {
                Ok(op) => op,
                Err(e) => {
                    self.poisoned.store(true, Ordering::SeqCst);
                    return Err(TransportError::Platform(e.to_string()));
                }
            };
            let async_op: IAsyncOperation<u32> = match store_op.cast() {
                Ok(op) => op,
                Err(e) => {
                    self.poisoned.store(true, Ordering::SeqCst);
                    return Err(TransportError::Platform(e.to_string()));
                }
            };
            match await_op_with_timeout(&async_op, timeout) {
                Ok(stored) if stored as usize == data.len() => Ok(()),
                Ok(stored) => {
                    self.poisoned.store(true, Ordering::SeqCst);
                    Err(TransportError::Platform(format!(
                        "short RFCOMM write: stored {stored} of {} bytes",
                        data.len()
                    )))
                }
                Err(err) => {
                    // On timeout/cancel, DataWriter may still retain unstored bytes; poison the link
                    // so subsequent writes cannot prepend stale bytes onto a new RCSP frame.
                    self.poisoned.store(true, Ordering::SeqCst);
                    Err(err)
                }
            }
        }

        fn close_inner(&mut self) {
            if self.closed {
                return;
            }
            self.closed = true;
            self.stop.store(true, Ordering::SeqCst);
            let (lock, cvar) = &*self.cancel_signal;
            if let Ok(mut stopped) = lock.lock() {
                *stopped = true;
                cvar.notify_all();
            }
            let _ = self.writer.Close();
            let _ = self.socket.Close();
            if let Some(handle) = self.reader_thread.take() {
                let (lock, cvar) = &*self.reader_exited;
                let exited = if let Ok(mut guard) = lock.lock() {
                    let deadline = Instant::now() + Duration::from_millis(1_500);
                    while !*guard {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        match cvar.wait_timeout(guard, rem) {
                            Ok((g, _)) => guard = g,
                            Err(e) => guard = e.into_inner().0,
                        }
                    }
                    *guard
                } else {
                    false
                };
                if exited {
                    let _ = handle.join();
                }
            }
            let _ = self.service.Close();
            let _ = self.device.Close();
        }

        pub fn close(mut self) {
            self.close_inner();
        }
    }

    impl Drop for WinSppLink {
        fn drop(&mut self) {
            self.close_inner();
        }
    }
}
