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
}

#[cfg(not(windows))]
mod imp {
    pub fn play_fit_test_cue() -> Result<(), u32> {
        Err(0)
    }

    pub fn stop_playback() {}

    pub fn shutdown_audio() {}
}

pub use imp::{play_fit_test_cue, shutdown_audio, stop_playback};
