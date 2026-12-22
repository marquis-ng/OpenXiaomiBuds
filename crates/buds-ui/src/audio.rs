//! Embedded looping audio playback for the Ear tip fit test (`0x0005`/`0x003C`).

#[cfg(windows)]
mod imp {
    use std::sync::Mutex;

    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Media::Audio::{
        PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY, SND_NODEFAULT,
    };
    use windows_core::PCWSTR;

    const RAW_WAV_LEN: usize = include_bytes!("../assets/fitness_detect.wav").len();

    #[repr(C, align(4))]
    struct AlignedWav([u8; RAW_WAV_LEN]);

    static FIT_TEST_WAV: AlignedWav = AlignedWav(*include_bytes!("../assets/fitness_detect.wav"));
    /// Serializes `PlaySoundW` start/stop across the UI and Tokio worker threads; `true` once shutting down.
    static AUDIO_SHUTTING_DOWN: Mutex<bool> = Mutex::new(false);

    /// Starts asynchronous playback of the embedded ear-tip fit test audio cue.
    pub fn play_fit_test_cue() -> Result<(), u32> {
        let guard = AUDIO_SHUTTING_DOWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard {
            return Err(0);
        }
        // SAFETY: `FIT_TEST_WAV` is a `'static`, 4-byte-aligned PCM WAV buffer
        // that remains valid for the entire lifetime of the process while
        // `PlaySoundW` streams it asynchronously.
        let ok = unsafe {
            PlaySoundW(
                PCWSTR((&raw const FIT_TEST_WAV).cast::<u16>()),
                None,
                SND_MEMORY | SND_ASYNC | SND_LOOP | SND_NODEFAULT,
            )
            .as_bool()
        };
        if ok {
            Ok(())
        } else {
            // SAFETY: Reads thread-local Win32 error immediately after `PlaySoundW` returned false.
            Err(unsafe { GetLastError().0 })
        }
    }

    /// Immediately stops any active `PlaySoundW` playback.
    pub fn stop_playback() {
        let _guard = AUDIO_SHUTTING_DOWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: Passing `PCWSTR::null()` with `SND_ASYNC` stops any active
        // asynchronous `PlaySoundW` playback on the current process.
        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, SND_ASYNC);
        }
    }

    /// Stops playback and prevents any racing worker call from restarting it during shutdown.
    pub fn shutdown_audio() {
        let mut guard = AUDIO_SHUTTING_DOWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = true;
        // SAFETY: Passing `PCWSTR::null()` with `SND_ASYNC` stops any active
        // asynchronous `PlaySoundW` playback on the current process.
        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, SND_ASYNC);
        }
    }

    /// Returns the `DEVPKEY_Device_ContainerId` GUID (as big-endian `u128`) of Windows' current
    /// default console audio render endpoint, used to target `Ctrl+Alt+N` when multiple earbuds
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

#[cfg(not(windows))]
mod imp {
    pub fn play_fit_test_cue() -> Result<(), u32> {
        Err(0)
    }

    pub fn stop_playback() {}

    pub fn shutdown_audio() {}

    pub fn default_audio_output_container_id() -> Option<u128> {
        None
    }
}

pub use imp::{
    default_audio_output_container_id, play_fit_test_cue, shutdown_audio, stop_playback,
};
