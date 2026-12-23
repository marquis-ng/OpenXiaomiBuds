//! Windows audio helpers: embedded looping playback with smooth fade-out for the Ear tip fit test
//! (`0x0005`/`0x003C`) and active default audio output `ContainerId` lookup for multi-device hotkey targeting.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Media::Audio::{
        CALLBACK_EVENT, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE,
        waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
        waveOutWrite,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    static FIT_TEST_WAV: &[u8] = include_bytes!("../assets/fitness_detect.wav");

    struct PlaybackHandle {
        stop: Arc<AtomicBool>,
        thread: JoinHandle<()>,
    }

    struct AudioState {
        shutting_down: bool,
        active: Option<PlaybackHandle>,
    }

    /// Serializes fit-test playback start/stop across the UI and Tokio worker threads.
    static AUDIO_STATE: Mutex<AudioState> = Mutex::new(AudioState {
        shutting_down: false,
        active: None,
    });

    struct WavPcm<'a> {
        channels: u16,
        sample_rate: u32,
        bits_per_sample: u16,
        data: &'a [u8],
    }

    fn parse_pcm_wav(bytes: &[u8]) -> Option<WavPcm<'_>> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return None;
        }
        let mut pos = 12usize;
        let mut fmt: Option<(u16, u32, u16)> = None;
        let mut data: Option<&[u8]> = None;

        while pos + 8 <= bytes.len() {
            let id = &bytes[pos..pos + 4];
            let len = usize::try_from(u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]))
            .ok()?;
            pos += 8;
            if pos.checked_add(len).is_none_or(|end| end > bytes.len()) {
                return None;
            }
            let chunk = &bytes[pos..pos + len];
            if id == b"fmt " && chunk.len() >= 16 {
                let audio_format = u16::from_le_bytes([chunk[0], chunk[1]]);
                let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
                let sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
                if audio_format == 1 && channels > 0 && sample_rate > 0 && bits_per_sample == 16 {
                    fmt = Some((channels, sample_rate, bits_per_sample));
                }
            } else if id == b"data" {
                data = Some(chunk);
            }
            // RIFF chunks are word-aligned (padded to even byte count).
            pos = pos.saturating_add(len + (len & 1));
        }

        let (channels, sample_rate, bits_per_sample) = fmt?;
        let data = data?;
        let frame_bytes = usize::from(channels) * usize::from(bits_per_sample / 8);
        if frame_bytes == 0 || data.len() < frame_bytes {
            return None;
        }
        let aligned_len = (data.len() / frame_bytes) * frame_bytes;
        Some(WavPcm {
            channels,
            sample_rate,
            bits_per_sample,
            data: &data[..aligned_len],
        })
    }

    fn fill_looping_pcm(src: &[u8], cursor: &mut usize, dst: &mut [u8]) {
        let mut written = 0usize;
        while written < dst.len() {
            let avail = src.len() - *cursor;
            let take = avail.min(dst.len() - written);
            dst[written..written + take].copy_from_slice(&src[*cursor..*cursor + take]);
            written += take;
            *cursor += take;
            if *cursor >= src.len() {
                *cursor = 0;
            }
        }
    }

    fn apply_linear_fade_out_i16(buf: &mut [u8], channels: usize) {
        let frame_bytes = channels * 2;
        if frame_bytes == 0 {
            return;
        }
        let total_frames = buf.len() / frame_bytes;
        if total_frames == 0 {
            return;
        }
        for frame in 0..total_frames {
            // Smooth linear ramp from 1.0 down to 0.0 across the chunk so the final frame is exact 0.
            let rem = total_frames.saturating_sub(1 + frame);
            for ch in 0..channels {
                let off = frame * frame_bytes + ch * 2;
                let sample = i32::from(i16::from_le_bytes([buf[off], buf[off + 1]]));
                let scaled = (sample * i32::try_from(rem).unwrap_or(0))
                    / i32::try_from(total_frames).unwrap_or(1);
                #[allow(clippy::cast_possible_truncation)]
                let out = (scaled as i16).to_le_bytes();
                buf[off] = out[0];
                buf[off + 1] = out[1];
            }
        }
    }

    struct EventGuard(HANDLE);

    impl Drop for EventGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid event handle created by `CreateEventW`.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    const STOP_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

    #[allow(clippy::too_many_lines)]
    fn run_waveout_loop(stop: &Arc<AtomicBool>) -> Result<(), u32> {
        let wav = parse_pcm_wav(FIT_TEST_WAV).ok_or(1u32)?;
        let block_align = wav.channels * (wav.bits_per_sample / 8);
        let avg_bytes_per_sec = wav.sample_rate * u32::from(block_align);
        let format = WAVEFORMATEX {
            wFormatTag: u16::try_from(WAVE_FORMAT_PCM).unwrap_or(1),
            nChannels: wav.channels,
            nSamplesPerSec: wav.sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: wav.bits_per_sample,
            cbSize: 0,
        };

        // SAFETY: Auto-reset unnamed event with default security attributes.
        let done_event =
            EventGuard(unsafe { CreateEventW(None, false, false, None) }.map_err(|_| 1u32)?);

        let mut hwo = HWAVEOUT::default();
        // SAFETY: `hwo` and `format` are valid stack locals; `done_event.0` outlives `waveOutClose`.
        let open_err = unsafe {
            waveOutOpen(
                Some(&raw mut hwo),
                WAVE_MAPPER,
                &raw const format,
                Some(done_event.0.0 as usize),
                None,
                CALLBACK_EVENT,
            )
        };
        if open_err != 0 {
            return Err(open_err);
        }

        // Two 15 ms buffers keep stop latency ~30-45 ms while avoiding underruns and mid-sample pops.
        let chunk_frames = ((wav.sample_rate as usize) * 15 / 1000).max(1);
        let chunk_bytes = chunk_frames * usize::from(block_align);
        let mut buffers = [vec![0u8; chunk_bytes], vec![0u8; chunk_bytes]];
        let mut headers = [WAVEHDR::default(), WAVEHDR::default()];
        let mut prepared = [false, false];
        let mut in_flight = [false, false];
        let mut cursor = 0usize;

        let hdr_size = u32::try_from(size_of::<WAVEHDR>()).unwrap_or(0);
        let buf_len_u32 = u32::try_from(chunk_bytes).unwrap_or(0);

        let mut failed_code: Option<u32> = None;
        for idx in 0..2 {
            headers[idx].lpData = windows_core::PSTR(buffers[idx].as_mut_ptr());
            headers[idx].dwBufferLength = buf_len_u32;
            // SAFETY: `headers[idx]` points to `buffers[idx]` which stays pinned in place until unprepared.
            let prep = unsafe { waveOutPrepareHeader(hwo, &raw mut headers[idx], hdr_size) };
            if prep != 0 {
                failed_code = Some(prep);
                break;
            }
            prepared[idx] = true;
        }

        if failed_code.is_none() {
            // Prime both buffers to start seamless playback.
            for idx in 0..2 {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                fill_looping_pcm(wav.data, &mut cursor, &mut buffers[idx]);
                // SAFETY: `headers[idx]` was prepared above and its backing buffer is valid.
                let wr = unsafe { waveOutWrite(hwo, &raw mut headers[idx], hdr_size) };
                if wr != 0 {
                    failed_code = Some(wr);
                    break;
                }
                in_flight[idx] = true;
            }
        }

        let mut fade_submitted = false;
        let mut silence_submitted = false;
        let mut stop_started_at: Option<Instant> = None;
        let mut needs_reset = false;
        while failed_code.is_none() {
            let stopping = stop.load(Ordering::Acquire);
            if stopping {
                let started = *stop_started_at.get_or_insert_with(Instant::now);
                if started.elapsed() >= STOP_DRAIN_TIMEOUT {
                    needs_reset = true;
                    break;
                }
            }
            for idx in 0..2 {
                // SAFETY: `headers[idx]` is a valid local `WAVEHDR`; volatile read observes
                // `WHDR_DONE` written by the Windows audio driver after `WaitForSingleObject`.
                let flags = unsafe { std::ptr::read_volatile(&raw const headers[idx].dwFlags) };
                let done = !in_flight[idx] || (flags & WHDR_DONE) != 0;
                if !done {
                    continue;
                }
                in_flight[idx] = false;
                if !stopping {
                    fill_looping_pcm(wav.data, &mut cursor, &mut buffers[idx]);
                } else if !fade_submitted {
                    fill_looping_pcm(wav.data, &mut cursor, &mut buffers[idx]);
                    apply_linear_fade_out_i16(&mut buffers[idx], usize::from(wav.channels));
                    fade_submitted = true;
                } else if !silence_submitted {
                    buffers[idx].fill(0);
                    silence_submitted = true;
                } else {
                    continue;
                }
                // SAFETY: `headers[idx]` is prepared and no longer in flight (`WHDR_DONE` set).
                let wr = unsafe { waveOutWrite(hwo, &raw mut headers[idx], hdr_size) };
                if wr != 0 {
                    failed_code = Some(wr);
                    break;
                }
                in_flight[idx] = true;
            }

            if stopping && silence_submitted && !in_flight[0] && !in_flight[1] {
                break;
            }
            // SAFETY: `done_event.0` is a valid auto-reset event signaled by `waveOut` on buffer completion.
            unsafe {
                let _ = WaitForSingleObject(done_event.0, 20);
            }
        }

        if failed_code.is_some() || needs_reset {
            // SAFETY: Aborts any remaining queued buffers on error or drain timeout before unpreparing.
            unsafe {
                let _ = waveOutReset(hwo);
            }
        }
        for idx in 0..2 {
            if prepared[idx] {
                // SAFETY: All buffers are either finished or reset; unprepare before `buffers` drop.
                unsafe {
                    let _ = waveOutUnprepareHeader(hwo, &raw mut headers[idx], hdr_size);
                }
            }
        }
        // SAFETY: `hwo` is valid and all headers are unprepared.
        unsafe {
            let _ = waveOutClose(hwo);
        }

        failed_code.map_or(Ok(()), Err)
    }

    /// Starts asynchronous looping playback of the embedded ear-tip fit test audio cue.
    pub fn play_fit_test_cue() -> Result<(), u32> {
        let prev = {
            let mut state = AUDIO_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.shutting_down {
                return Err(0);
            }
            state.active.take()
        };
        if let Some(handle) = prev {
            handle.stop.store(true, Ordering::Release);
            let _ = handle.thread.join();
        }

        let mut state = AUDIO_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.shutting_down {
            return Err(0);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("buds-fit-test-audio".into())
            .spawn(move || {
                if let Err(code) = run_waveout_loop(&stop_bg) {
                    tracing::warn!(code, "fit-test waveOut playback failed");
                }
            })
            .map_err(|_| 1u32)?;
        state.active = Some(PlaybackHandle { stop, thread });
        Ok(())
    }

    /// Signals active fit-test playback to fade out smoothly (~15 ms) and stop.
    pub fn stop_playback() {
        let state = AUDIO_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(handle) = &state.active {
            handle.stop.store(true, Ordering::Release);
        }
    }

    /// Stops playback, waits for the audio thread to exit cleanly, and prevents restarts during shutdown.
    pub fn shutdown_audio() {
        let prev = {
            let mut state = AUDIO_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.shutting_down = true;
            state.active.take()
        };
        if let Some(handle) = prev {
            handle.stop.store(true, Ordering::Release);
            let _ = handle.thread.join();
        }
    }

    /// Returns the `DEVPKEY_Device_ContainerId` GUID (as big-endian `u128`) of Windows' current
    /// default console audio render endpoint, used to target the global noise-control hotkey when multiple earbuds
    /// are connected simultaneously.
    pub fn default_audio_output_container_id() -> Option<u128> {
        use windows::Win32::Foundation::PROPERTYKEY;
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
        };
        use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
        use windows_core::GUID;

        // Standard Windows `PKEY_Device_ContainerId` (`{8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c}`, pid 2).
        const PKEY_DEVICE_CONTAINER_ID: PROPERTYKEY = PROPERTYKEY {
            fmtid: GUID::from_u128(0x8c7e_d206_3f8a_4827_b3ab_ae9e_1fae_fc6c),
            pid: 2,
        };

        // SAFETY: Called on the COM-initialized UI thread; COM interfaces are released on drop.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
        // SAFETY: `enumerator` is a valid `IMMDeviceEnumerator`.
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
        // SAFETY: `device` is a valid `IMMDevice`.
        let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
        // SAFETY: `store` is a valid `IPropertyStore`.
        let pkey = PKEY_DEVICE_CONTAINER_ID;
        let prop = unsafe { store.GetValue(&raw const pkey) }.ok()?;
        parse_guid_u128(&prop.to_string()).filter(|&g| g != 0)
    }

    fn parse_guid_u128(raw: &str) -> Option<u128> {
        let trimmed = raw.trim().trim_start_matches('{').trim_end_matches('}');
        let hex: String = trimmed.chars().filter(|&c| c != '-').collect();
        if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u128::from_str_radix(&hex, 16).ok()
    }
}

#[cfg(windows)]
pub use imp::{
    default_audio_output_container_id, play_fit_test_cue, shutdown_audio, stop_playback,
};
