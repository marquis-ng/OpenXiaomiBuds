#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Entry point for the native Windows 10/11 `WinUI` 3 Xiaomi/Redmi TWS companion.

#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod cloud;
#[cfg(windows)]
mod notify;
#[cfg(windows)]
mod prefs;
#[cfg(windows)]
mod state;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod views;

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "buds-ui is a native Windows 10/11 `WinUI` 3 application and must be run on Windows."
    );
}

#[cfg(windows)]
struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Handle was created by `CreateMutexW` and owned exclusively by this guard.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn focus_existing_window() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, IsIconic, PostMessageW, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, ShowWindowAsync,
    };
    use windows_core::BOOL;

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut title = [0u16; 64];
        // SAFETY: `title` is a valid writable UTF-16 buffer for `GetWindowTextW`.
        let title_len = unsafe { GetWindowTextW(hwnd, &mut title) };
        if title_len <= 0 {
            return BOOL(1);
        }
        let Ok(title_len) = usize::try_from(title_len) else {
            return BOOL(1);
        };
        if String::from_utf16_lossy(&title[..title_len]) != "OpenXiaomiBuds" {
            return BOOL(1);
        }

        let mut class = [0u16; 128];
        // SAFETY: `class` is a valid writable UTF-16 buffer for `GetClassNameW`.
        let class_len = unsafe { GetClassNameW(hwnd, &mut class) };
        if class_len <= 0 {
            return BOOL(1);
        }
        let Ok(class_len) = usize::try_from(class_len) else {
            return BOOL(1);
        };
        let class_name = String::from_utf16_lossy(&class[..class_len]);
        if class_name == "Microsoft.UI.Windowing.DesktopWindow"
            || class_name == "WinUIDesktopWin32WindowClass"
        {
            // SAFETY: `lparam` points to `found: HWND` on the caller's stack for the duration of `EnumWindows`.
            unsafe {
                let out = lparam.0 as *mut HWND;
                *out = hwnd;
            }
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut found = HWND::default();
    // SAFETY: `found` lives on the stack for the entire synchronous `EnumWindows` call.
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&raw mut found as isize));
        if !found.is_invalid() {
            tray::uncloak_window(found);
            let activate_msg = tray::activate_message_id();
            if activate_msg != 0
                && PostMessageW(Some(found), activate_msg, WPARAM(0), LPARAM(0)).is_ok()
            {
                let _ = SetForegroundWindow(found);
            } else {
                if IsIconic(found).as_bool() {
                    let _ = ShowWindowAsync(found, SW_RESTORE);
                } else {
                    let _ = ShowWindowAsync(found, SW_SHOW);
                }
                let _ = SetForegroundWindow(found);
            }
        }
    }
}

#[cfg(windows)]
enum InstanceLock {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
    Failed(windows_core::Error),
}

#[cfg(windows)]
fn acquire_single_instance(start_minimized: bool) -> InstanceLock {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows_core::w;

    // SAFETY: Constant NUL-terminated UTF-16 mutex name; return handle is checked before wrapping.
    match unsafe { CreateMutexW(None, false, w!(r"Local\OpenXiaomiBuds.SingleInstance")) } {
        Ok(handle) => {
            // SAFETY: Immediately inspects thread-local last error from `CreateMutexW`.
            let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already_exists {
                // SAFETY: `handle` is a valid mutex handle to release before exiting.
                unsafe {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                }
                if !start_minimized {
                    focus_existing_window();
                }
                return InstanceLock::AlreadyRunning;
            }
            InstanceLock::Acquired(SingleInstanceGuard(handle))
        }
        Err(err) => {
            if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                if !start_minimized {
                    focus_existing_window();
                }
                return InstanceLock::AlreadyRunning;
            }
            InstanceLock::Failed(err)
        }
    }
}

#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    let start_minimized = std::env::args()
        .skip(1)
        .any(|arg| arg.eq_ignore_ascii_case("--minimized"));

    let _instance_guard = match acquire_single_instance(start_minimized) {
        InstanceLock::Acquired(guard) => Some(guard),
        InstanceLock::AlreadyRunning => return Ok(()),
        InstanceLock::Failed(err) => {
            eprintln!("warning: single-instance mutex failed ({err}); continuing");
            None
        }
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "buds_ui=info,buds_transport=info".into()),
        )
        .init();

    if start_minimized {
        tray::arm_startup_cloak();
    }

    windows_reactor::App::run_component::<views::BudsDashboard>(start_minimized)
}
