//! Minimal Windows system tray icon and close-to-tray background lifecycle.
//!
//! - Tray icon is shown **only** when background mode is enabled (`prefs.needs_background()`).
//! - Tooltip is static (`"OpenXiaomiBuds"`).
//! - Left-click toggles main window visibility; right-click shows a native `Open` / `Quit` menu.
//! - Subclasses the main `WinUI` 3 window so `WM_CLOSE` hides to tray instead of exiting when
//!   background mode is active, and `WM_SHOWWINDOW` notifies the dashboard when restored.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, EndMenu,
    EnumWindows, GetClassNameW, GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowTextW,
    GetWindowThreadProcessId, HCBT_ACTIVATE, HCBT_CREATEWND, HHOOK, HICON, IDI_APPLICATION,
    IMAGE_ICON, IsIconic, IsWindowVisible, KillTimer, LR_DEFAULTSIZE, LR_LOADFROMFILE, LoadIconW,
    LoadImageW, MF_STRING, MSG, MSGFLT_ALLOW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWMINNOACTIVE, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowsHookExW, ShowWindow, ShowWindowAsync, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx, WH_CBT,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONUP,
    WM_NCDESTROY, WM_NULL, WM_RBUTTONUP, WM_SHOWWINDOW, WM_TIMER, WNDCLASSW,
};
use windows_core::{BOOL, HSTRING, PCWSTR, w};

use crate::prefs::ShortcutBinding;
use crate::state::AppMessage;

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_SYNC_TRAY: u32 = WM_APP + 2;
const WM_QUIT_WORKER: u32 = WM_APP + 3;
const WM_SYNC_HOTKEY: u32 = WM_APP + 4;
const WM_MAIN_SHOW: u32 = WM_APP + 5;
const WM_MAIN_HIDE: u32 = WM_APP + 6;
const HOTKEY_NOISE_CYCLE_ID: i32 = 1;

const TRAY_ICON_ID: u32 = 1;
const TRAY_RETRY_TIMER_ID: usize = 1;
const TRAY_RETRY_FAST_MS: u32 = 1_500;
const TRAY_RETRY_SLOW_MS: u32 = 5_000;
const TRAY_RETRY_FAST_LIMIT: u32 = 20;
const IDM_OPEN: usize = 1001;
const IDM_QUIT: usize = 1002;
const MAIN_SUBCLASS_ID: usize = 0x4F58_4254;
const GWLP_USERDATA: windows::Win32::UI::WindowsAndMessaging::WINDOW_LONG_PTR_INDEX =
    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA;

static STARTUP_CBT_HOOK: AtomicIsize = AtomicIsize::new(0);

fn is_winui_main_window_class(hwnd: HWND) -> bool {
    let mut class = [0u16; 128];
    // SAFETY: `class` is a valid writable UTF-16 buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut class) };
    let Ok(len) = usize::try_from(len) else {
        return false;
    };
    if len == 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&class[..len]);
    name == "Microsoft.UI.Windowing.DesktopWindow" || name == "WinUIDesktopWin32WindowClass"
}

fn set_window_cloaked(hwnd: HWND, cloaked: bool) {
    let value: i32 = i32::from(cloaked);
    let size = u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4);
    // SAFETY: `value` is a valid `BOOL`-sized `i32` for `DWMWA_CLOAK`.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&raw const value).cast(), size);
    }
}

unsafe extern "system" fn startup_cloak_cbt_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if (code == HCBT_CREATEWND.cast_signed() || code == HCBT_ACTIVATE.cast_signed())
        && wparam.0 != 0
    {
        let hwnd = HWND(wparam.0 as *mut core::ffi::c_void);
        if is_winui_main_window_class(hwnd) {
            set_window_cloaked(hwnd, true);
        }
    }
    // SAFETY: Forward to the next hook in the chain per Win32 CBT hook contract.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub fn uncloak_window(hwnd: HWND) {
    set_window_cloaked(hwnd, false);
}

/// Returns the process-wide registered Win32 message ID used by a second instance to activate
/// the existing main window asynchronously via `PostMessageW`.
pub fn activate_message_id() -> u32 {
    static MSG_ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG_ID.get_or_init(|| {
        // SAFETY: Constant NUL-terminated UTF-16 message name.
        unsafe { RegisterWindowMessageW(w!("OpenXiaomiBuds.Activate")) }
    })
}

pub fn disarm_and_uncloak_fallback() {
    disarm_startup_cloak();
    if let Some(hwnd) = find_own_main_window() {
        set_window_cloaked(hwnd, false);
    }
}

/// Installs a thread-local `WH_CBT` hook on the UI thread so `--minimized` launches cloak
/// the `WinUI` 3 window via `DWMWA_CLOAK` before its initial activation, preventing a brief
/// black frame flash prior to `SW_HIDE`.
pub fn arm_startup_cloak() {
    if STARTUP_CBT_HOOK.load(Ordering::Acquire) != 0 {
        return;
    }
    // SAFETY: Installs a thread-local CBT hook on the current UI thread.
    let tid = unsafe { GetCurrentThreadId() };
    if let Ok(hook) = unsafe { SetWindowsHookExW(WH_CBT, Some(startup_cloak_cbt_proc), None, tid) }
    {
        STARTUP_CBT_HOOK.store(hook.0 as isize, Ordering::Release);
    }
}

/// Removes the temporary startup `WH_CBT` cloak hook if still installed.
fn disarm_startup_cloak() {
    let raw = STARTUP_CBT_HOOK.swap(0, Ordering::AcqRel);
    if raw != 0 {
        // SAFETY: `raw` is a valid `HHOOK` returned by `SetWindowsHookExW`.
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut core::ffi::c_void));
        }
    }
}

struct TrayShared {
    background_enabled: AtomicBool,
    force_exit: AtomicBool,
    main_hwnd: AtomicIsize,
    tray_hwnd: AtomicIsize,
    hotkey: Mutex<Option<ShortcutBinding>>,
    on_msg: Arc<dyn Fn(AppMessage) + Send + Sync>,
}

impl TrayShared {
    fn post_tray_message(&self, msg: u32) {
        let raw = self.tray_hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            // SAFETY: `hwnd` is the tray worker's hidden top-level window; `PostMessageW` is thread-safe.
            unsafe {
                let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuState {
    Idle,
    Open,
    OpenPendingDestroy,
}

struct TrayWindowState {
    shared: Arc<TrayShared>,
    icon: HICON,
    owns_icon: bool,
    tray_added: bool,
    retry_attempts: Option<u32>,
    hotkey_registered: bool,
    taskbar_created_msg: u32,
    menu_state: MenuState,
    last_toggle_at: Option<Instant>,
}

/// Manages the background Win32 tray thread and main-window close-to-tray subclass.
pub struct TrayController {
    shared: Arc<TrayShared>,
    main_hooked: AtomicBool,
    worker: Option<JoinHandle<()>>,
}

impl TrayController {
    pub fn spawn<F>(
        initial_enabled: bool,
        initial_hotkey: Option<ShortcutBinding>,
        icon_path: Option<String>,
        on_msg: F,
    ) -> Self
    where
        F: Fn(AppMessage) + Send + Sync + 'static,
    {
        let shared = Arc::new(TrayShared {
            background_enabled: AtomicBool::new(initial_enabled),
            force_exit: AtomicBool::new(false),
            main_hwnd: AtomicIsize::new(0),
            tray_hwnd: AtomicIsize::new(0),
            hotkey: Mutex::new(initial_hotkey),
            on_msg: Arc::new(on_msg),
        });
        let worker_shared = Arc::clone(&shared);

        let worker = std::thread::Builder::new()
            .name("buds-tray-worker".into())
            .spawn(move || run_tray_thread(worker_shared, icon_path.as_deref()))
            .ok();

        Self {
            shared,
            main_hooked: AtomicBool::new(false),
            worker,
        }
    }

    pub fn set_background_enabled(&self, enabled: bool) {
        self.shared
            .background_enabled
            .store(enabled, Ordering::SeqCst);
        self.post_worker_message(WM_SYNC_TRAY);
    }

    pub fn set_hotkey(&self, binding: Option<ShortcutBinding>) {
        if let Ok(mut guard) = self.shared.hotkey.lock() {
            *guard = binding;
        }
        self.post_worker_message(WM_SYNC_HOTKEY);
    }

    /// Returns a thread-safe callback that brings the main window to the foreground.
    pub fn show_window_callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::clone(&self.shared);
        Arc::new(move || {
            if !shared.force_exit.load(Ordering::Acquire) {
                show_main_window(&shared);
            }
        })
    }

    fn post_worker_message(&self, msg: u32) {
        self.shared.post_tray_message(msg);
    }

    /// Hooks the process's main `WinUI` 3 window on the UI thread to intercept `WM_CLOSE`.
    /// Returns `true` once the hook is installed.
    pub fn ensure_main_window_hooked(&self, start_minimized: bool) -> bool {
        if self.main_hooked.load(Ordering::Acquire) {
            return true;
        }
        let Some(hwnd) = find_own_main_window() else {
            return false;
        };
        let ref_data = Arc::into_raw(Arc::clone(&self.shared)) as usize;
        // SAFETY: Called on the UI thread that owns `hwnd`; `ref_data` is reclaimed in `WM_NCDESTROY`.
        let installed = unsafe {
            SetWindowSubclass(hwnd, Some(main_window_subclass), MAIN_SUBCLASS_ID, ref_data)
        }
        .as_bool();
        if !installed {
            // SAFETY: Subclass installation failed, so reclaim the leaked `Arc` reference immediately.
            unsafe {
                drop(Arc::from_raw(ref_data as *const TrayShared));
            }
            return false;
        }

        self.shared
            .main_hwnd
            .store(hwnd.0 as isize, Ordering::Release);
        self.main_hooked.store(true, Ordering::Release);

        if start_minimized {
            let hide_to_tray = self.shared.background_enabled.load(Ordering::Acquire);
            let cmd = if hide_to_tray {
                SW_HIDE
            } else {
                SW_SHOWMINNOACTIVE
            };
            // SAFETY: `hwnd` is our own valid main window handle on the UI thread.
            unsafe {
                let _ = ShowWindow(hwnd, cmd);
            }
            if hide_to_tray {
                self.post_worker_message(WM_SYNC_TRAY);
            }
        }
        disarm_startup_cloak();
        set_window_cloaked(hwnd, false);
        true
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        disarm_startup_cloak();
        self.shared.force_exit.store(true, Ordering::SeqCst);
        self.shared.post_tray_message(WM_QUIT_WORKER);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn find_own_main_window() -> Option<HWND> {
    struct Search {
        pid: u32,
        found: HWND,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Search` on the caller's stack for the duration of `EnumWindows`.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut window_pid = 0u32;
        // SAFETY: `window_pid` is a valid writable `u32`.
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut window_pid));
        }
        if window_pid != search.pid {
            return BOOL(1);
        }

        let mut title = [0u16; 64];
        // SAFETY: `title` is a valid writable UTF-16 buffer.
        let title_len = unsafe { GetWindowTextW(hwnd, &mut title) };
        let Ok(title_len) = usize::try_from(title_len) else {
            return BOOL(1);
        };
        if title_len == 0 || String::from_utf16_lossy(&title[..title_len]) != "OpenXiaomiBuds" {
            return BOOL(1);
        }

        let mut class = [0u16; 128];
        // SAFETY: `class` is a valid writable UTF-16 buffer.
        let class_len = unsafe { GetClassNameW(hwnd, &mut class) };
        let Ok(class_len) = usize::try_from(class_len) else {
            return BOOL(1);
        };
        if class_len == 0 {
            return BOOL(1);
        }
        let class_name = String::from_utf16_lossy(&class[..class_len]);
        if class_name == "Microsoft.UI.Windowing.DesktopWindow"
            || class_name == "WinUIDesktopWin32WindowClass"
        {
            search.found = hwnd;
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut search = Search {
        pid: std::process::id(),
        found: HWND::default(),
    };
    // SAFETY: `search` lives on the stack for the synchronous `EnumWindows` call.
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&raw mut search as isize));
    }
    (!search.found.is_invalid()).then_some(search.found)
}

unsafe extern "system" fn main_window_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    if dwrefdata != 0 {
        // SAFETY: `dwrefdata` is an `Arc::into_raw` pointer valid until `WM_NCDESTROY`.
        let shared = unsafe { &*(dwrefdata as *const TrayShared) };
        if msg == WM_CLOSE
            && shared.background_enabled.load(Ordering::Acquire)
            && !shared.force_exit.load(Ordering::Acquire)
        {
            // SAFETY: `hwnd` is our main window; hiding instead of closing keeps background mode alive.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            shared.post_tray_message(WM_SYNC_TRAY);
            (shared.on_msg)(AppMessage::EnteredBackground);
            return LRESULT(0);
        }
        let activate_msg = activate_message_id();
        if msg == WM_MAIN_SHOW || (activate_msg != 0 && msg == activate_msg) {
            set_window_cloaked(hwnd, false);
            // SAFETY: Running on the UI thread that owns `hwnd`.
            let was_visible = unsafe {
                let vis = IsWindowVisible(hwnd).as_bool();
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
                vis
            };
            // Hidden -> visible already dispatched `EnteredForeground` synchronously via `WM_SHOWWINDOW`.
            if was_visible {
                (shared.on_msg)(AppMessage::EnteredForeground);
            }
            return LRESULT(0);
        }
        if msg == WM_MAIN_HIDE {
            // SAFETY: Running on the UI thread that owns `hwnd`.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            (shared.on_msg)(AppMessage::EnteredBackground);
            return LRESULT(0);
        }
        if msg == WM_SHOWWINDOW && wparam.0 != 0 {
            set_window_cloaked(hwnd, false);
            (shared.on_msg)(AppMessage::EnteredForeground);
        }
    }

    if msg == WM_NCDESTROY {
        // SAFETY: Detach the subclass and reclaim the `Arc<TrayShared>` once as the window dies.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(main_window_subclass), uidsubclass);
            if dwrefdata != 0 {
                drop(Arc::from_raw(dwrefdata as *const TrayShared));
            }
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
    }

    // SAFETY: Forward all unhandled messages to the next subclass in the chain.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

fn load_tray_icon(icon_path: Option<&str>) -> (HICON, bool) {
    if let Some(path) = icon_path {
        let wide = HSTRING::from(path);
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 path; `LR_LOADFROMFILE` loads a standalone icon.
        if let Ok(handle) = unsafe {
            LoadImageW(
                None,
                &wide,
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            )
        } && !handle.is_invalid()
        {
            return (HICON(handle.0), true);
        }
    }
    // SAFETY: Standard system fallback icon; shared system icons must not be destroyed.
    let fallback = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
    (fallback, false)
}

fn notify_icon_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut tip = [0u16; 128];
    for (slot, unit) in tip.iter_mut().zip("OpenXiaomiBuds".encode_utf16()) {
        *slot = unit;
    }
    NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: icon,
        szTip: tip,
        ..Default::default()
    }
}

fn stop_retry_timer(hwnd: HWND, state: &mut TrayWindowState) {
    if state.retry_attempts.take().is_some() {
        // SAFETY: `hwnd` owns `TRAY_RETRY_TIMER_ID` on this thread.
        unsafe {
            let _ = KillTimer(Some(hwnd), TRAY_RETRY_TIMER_ID);
        }
    }
}

fn arm_retry_timer(hwnd: HWND, state: &mut TrayWindowState) {
    let attempts = state.retry_attempts.unwrap_or(0).saturating_add(1);
    let interval_ms = if attempts <= TRAY_RETRY_FAST_LIMIT {
        TRAY_RETRY_FAST_MS
    } else {
        TRAY_RETRY_SLOW_MS
    };
    // SAFETY: `hwnd` is owned by this thread; `SetTimer` replaces any existing timer with the same ID.
    unsafe {
        let _ = SetTimer(Some(hwnd), TRAY_RETRY_TIMER_ID, interval_ms, None);
    }
    state.retry_attempts = Some(attempts);
}

fn sync_tray_icon(hwnd: HWND, state_ptr: *mut TrayWindowState) {
    // SAFETY: Short borrow with no Win32 IPC calls inside; dropped before `Shell_NotifyIconW`.
    let (want_icon, tray_added, icon) = unsafe {
        let state = &*state_ptr;
        (
            state.shared.background_enabled.load(Ordering::SeqCst),
            state.tray_added,
            state.icon,
        )
    };
    if want_icon && !tray_added {
        let data = notify_icon_data(hwnd, icon);
        // SAFETY: `data.cbSize` is initialized and `hwnd` is a valid window owned by this thread.
        // No `&mut TrayWindowState` borrow is held across `Shell_NotifyIconW`.
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &raw const data) }.as_bool();
        // Re-check `GWLP_USERDATA` in case a re-entrant message destroyed the window.
        let live_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayWindowState;
        if live_ptr == state_ptr {
            // SAFETY: Still live on this thread with no aliasing borrow.
            unsafe {
                let state = &mut *state_ptr;
                state.tray_added = added;
                if added {
                    stop_retry_timer(hwnd, state);
                } else {
                    arm_retry_timer(hwnd, state);
                }
            }
        }
    } else if !want_icon {
        // SAFETY: Single-threaded window procedure owns `state_ptr`.
        unsafe {
            stop_retry_timer(hwnd, &mut *state_ptr);
        }
        if tray_added {
            remove_tray_icon(hwnd, state_ptr);
        }
    }
}

fn unregister_hotkey(hwnd: HWND, state: &mut TrayWindowState) {
    if state.hotkey_registered {
        // SAFETY: `hwnd` owns the registered hotkey ID on this thread.
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_NOISE_CYCLE_ID);
        }
        state.hotkey_registered = false;
    }
}

fn sync_hotkey(hwnd: HWND, state: &mut TrayWindowState) {
    unregister_hotkey(hwnd, state);
    let binding = state.shared.hotkey.lock().ok().and_then(|g| *g);
    if let Some(shortcut) = binding.filter(|s| s.is_valid()) {
        // SAFETY: `hwnd` is owned by this thread; modifiers and virtual key code are valid Win32 values.
        let res = unsafe {
            RegisterHotKey(
                Some(hwnd),
                HOTKEY_NOISE_CYCLE_ID,
                shortcut.win32_modifiers(),
                shortcut.vk,
            )
        };
        if res.is_ok() {
            state.hotkey_registered = true;
        } else {
            (state.shared.on_msg)(AppMessage::HotkeyRegistrationFailed);
        }
    }
}

fn remove_tray_icon(hwnd: HWND, state_ptr: *mut TrayWindowState) {
    // SAFETY: Short borrow with no Win32 IPC calls inside; dropped before `Shell_NotifyIconW`.
    let (tray_added, icon) = unsafe {
        let state = &mut *state_ptr;
        let was_added = state.tray_added;
        state.tray_added = false;
        (was_added, state.icon)
    };
    if tray_added {
        let data = notify_icon_data(hwnd, icon);
        // SAFETY: `data.cbSize` is initialized and `hwnd` owns the registered tray icon.
        // No `&mut TrayWindowState` borrow is held across `Shell_NotifyIconW`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &raw const data);
        }
    }
}

fn resolve_main_hwnd(shared: &TrayShared) -> Option<(HWND, bool)> {
    let raw = shared.main_hwnd.load(Ordering::Acquire);
    if raw != 0 {
        return Some((HWND(raw as *mut core::ffi::c_void), true));
    }
    // Do not cache before `ensure_main_window_hooked` installs the subclass.
    find_own_main_window().map(|hwnd| (hwnd, false))
}

fn show_main_window(shared: &TrayShared) {
    if let Some((main_hwnd, hooked)) = resolve_main_hwnd(shared) {
        if hooked {
            // SAFETY: Marshal show/restore + `SetForegroundWindow` onto the UI thread via
            // `PostMessageW` to avoid both cross-thread `ShowWindow` deadlock and focus races.
            unsafe {
                let _ = PostMessageW(Some(main_hwnd), WM_MAIN_SHOW, WPARAM(0), LPARAM(0));
            }
        } else {
            // Subclass not yet installed; use async show to avoid cross-thread `ShowWindow` deadlock.
            // SAFETY: `main_hwnd` is our own top-level window handle.
            unsafe {
                let _ = ShowWindowAsync(main_hwnd, SW_SHOW);
                let _ = SetForegroundWindow(main_hwnd);
            }
        }
    }
}

fn toggle_main_window(tray_hwnd: HWND, shared: &TrayShared) {
    let Some((main_hwnd, hooked)) = resolve_main_hwnd(shared) else {
        return;
    };
    // SAFETY: `main_hwnd` is our own top-level window handle.
    let visible = unsafe { IsWindowVisible(main_hwnd).as_bool() && !IsIconic(main_hwnd).as_bool() };
    if visible {
        if hooked {
            // SAFETY: Marshal hide onto the UI thread via `PostMessageW`.
            unsafe {
                let _ = PostMessageW(Some(main_hwnd), WM_MAIN_HIDE, WPARAM(0), LPARAM(0));
            }
        }
    } else {
        // Claim foreground permission only when showing the window so hiding does not steal focus.
        // SAFETY: `tray_hwnd` is this thread's valid tray window handle.
        unsafe {
            let _ = SetForegroundWindow(tray_hwnd);
        }
        show_main_window(shared);
    }
}

fn show_context_menu(tray_hwnd: HWND, shared: &Arc<TrayShared>) {
    // SAFETY: Creates a temporary Win32 popup menu destroyed before returning.
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        // SAFETY: Re-fetch `GWLP_USERDATA` on the owning thread to clear `menu_state`.
        let state_ptr =
            unsafe { GetWindowLongPtrW(tray_hwnd, GWLP_USERDATA) } as *mut TrayWindowState;
        if !state_ptr.is_null() {
            // SAFETY: Single-threaded window procedure owns `state_ptr`.
            unsafe {
                (*state_ptr).menu_state = MenuState::Idle;
            }
        }
        return;
    };
    // SAFETY: `menu` is a valid HMENU handle and labels are NUL-terminated UTF-16 literals.
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, IDM_OPEN, w!("Open"));
        let _ = AppendMenuW(menu, MF_STRING, IDM_QUIT, w!("Quit"));
    }

    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid writable `POINT`.
    unsafe {
        let _ = GetCursorPos(&raw mut pt);
        // Per Win32 TrackPopupMenu guidelines, foreground the owner window so clicking outside dismisses the menu.
        let _ = SetForegroundWindow(tray_hwnd);
    }

    // SAFETY: `menu` and `tray_hwnd` are valid handles on this thread; `TPM_RETURNCMD` returns the chosen ID.
    // No `&mut TrayWindowState` borrow is held across this nested modal message loop.
    let cmd = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            pt.x,
            pt.y,
            None,
            tray_hwnd,
            None,
        )
    };
    // SAFETY: Destroy the temporary popup menu and post WM_NULL per KB Q135788 so
    // subsequent outside clicks dismiss the menu reliably.
    unsafe {
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(tray_hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }

    let selected = usize::try_from(cmd.0).unwrap_or(0);
    // Re-fetch `GWLP_USERDATA` after the nested loop unwinds.
    let state_ptr = unsafe { GetWindowLongPtrW(tray_hwnd, GWLP_USERDATA) } as *mut TrayWindowState;
    let mut should_destroy = false;
    let mut should_remove_icon = false;
    if !state_ptr.is_null() {
        // SAFETY: Short borrow with no Win32 IPC calls inside; dropped before `remove_tray_icon`.
        let pending_destroy = unsafe {
            let state = &mut *state_ptr;
            let pending = state.menu_state == MenuState::OpenPendingDestroy;
            state.menu_state = MenuState::Idle;
            if pending {
                unregister_hotkey(tray_hwnd, state);
            }
            pending
        };
        should_remove_icon = selected == IDM_QUIT || pending_destroy;
        should_destroy = pending_destroy;
    }
    if should_remove_icon && !state_ptr.is_null() {
        remove_tray_icon(tray_hwnd, state_ptr);
    }

    if selected == IDM_OPEN {
        show_main_window(shared);
    } else if selected == IDM_QUIT {
        shared.force_exit.store(true, Ordering::Release);
        if let Some((main_hwnd, _)) = resolve_main_hwnd(shared) {
            // SAFETY: Post `WM_CLOSE` with `force_exit = true` so the main window exits cleanly.
            unsafe {
                let _ = PostMessageW(Some(main_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        } else {
            should_destroy = true;
        }
    }

    if should_destroy {
        // SAFETY: No `&mut TrayWindowState` borrow is held across `DestroyWindow` -> `WM_NCDESTROY`.
        unsafe {
            let _ = DestroyWindow(tray_hwnd);
        }
    }
}

fn handle_tray_icon_event(hwnd: HWND, state_ptr: *mut TrayWindowState, lparam: LPARAM) {
    let event = u32::try_from(lparam.0 & 0xFFFF).unwrap_or(0);
    if event == WM_LBUTTONUP {
        // SAFETY: `GetDoubleClickTime` has no preconditions and returns the system interval in ms.
        let dbl_ms = u64::from(unsafe { GetDoubleClickTime() }).max(200);
        // SAFETY: Single-threaded message loop; borrow is dropped before Win32 calls.
        let shared_to_toggle = unsafe {
            let state = &mut *state_ptr;
            if state
                .last_toggle_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(dbl_ms))
            {
                state.last_toggle_at = Some(Instant::now());
                Some(Arc::clone(&state.shared))
            } else {
                None
            }
        };
        if let Some(shared) = shared_to_toggle {
            toggle_main_window(hwnd, &shared);
        }
    } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
        // SAFETY: Single-threaded message loop; borrow is dropped before `show_context_menu`.
        let shared_for_menu = unsafe {
            let state = &mut *state_ptr;
            if state.menu_state == MenuState::Idle {
                state.menu_state = MenuState::Open;
                Some(Arc::clone(&state.shared))
            } else {
                None
            }
        };
        if let Some(shared) = shared_for_menu {
            show_context_menu(hwnd, &shared);
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` stores a pointer to `TrayWindowState` for the lifetime of this window.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayWindowState;
    if !state_ptr.is_null() {
        if msg == WM_TRAY_ICON {
            handle_tray_icon_event(hwnd, state_ptr, lparam);
            return LRESULT(0);
        }
        if msg == WM_SYNC_TRAY || (msg == WM_TIMER && wparam.0 == TRAY_RETRY_TIMER_ID) {
            sync_tray_icon(hwnd, state_ptr);
            return LRESULT(0);
        }
        if msg == WM_SYNC_HOTKEY {
            // SAFETY: `sync_hotkey` does not call re-entrant window APIs on `hwnd`.
            unsafe {
                sync_hotkey(hwnd, &mut *state_ptr);
            }
            return LRESULT(0);
        }
        if msg == WM_HOTKEY && wparam.0 == usize::try_from(HOTKEY_NOISE_CYCLE_ID).unwrap_or(0) {
            // SAFETY: Short borrow to clone `Arc<TrayShared>`.
            let shared = unsafe { Arc::clone(&(*state_ptr).shared) };
            (shared.on_msg)(AppMessage::HotkeyCycleNoise);
            return LRESULT(0);
        }
        // SAFETY: Read `taskbar_created_msg` without holding a long-lived `&mut` borrow.
        let taskbar_created_msg = unsafe { (*state_ptr).taskbar_created_msg };
        if taskbar_created_msg != 0 && msg == taskbar_created_msg {
            unsafe {
                (*state_ptr).tray_added = false;
            }
            sync_tray_icon(hwnd, state_ptr);
            return LRESULT(0);
        }
        if msg == WM_QUIT_WORKER {
            // SAFETY: Short borrow; dropped before `EndMenu` / `Shell_NotifyIconW` / `DestroyWindow`.
            let menu_open = unsafe {
                let state = &mut *state_ptr;
                if state.menu_state == MenuState::Idle {
                    stop_retry_timer(hwnd, state);
                    unregister_hotkey(hwnd, state);
                    false
                } else {
                    state.menu_state = MenuState::OpenPendingDestroy;
                    true
                }
            };
            if menu_open {
                // SAFETY: Dismiss the active popup menu on this thread so `TrackPopupMenu`
                // unwinds immediately instead of deadlocking `TrayController::drop`.
                unsafe {
                    let _ = EndMenu();
                }
                return LRESULT(0);
            }
            remove_tray_icon(hwnd, state_ptr);
            // SAFETY: Zero `&mut TrayWindowState` borrows exist across `DestroyWindow` -> `WM_NCDESTROY`.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        if msg == WM_NCDESTROY {
            // SAFETY: Short borrow for hotkey cleanup; dropped before `remove_tray_icon` and `Box::from_raw`.
            unsafe {
                stop_retry_timer(hwnd, &mut *state_ptr);
                unregister_hotkey(hwnd, &mut *state_ptr);
            }
            remove_tray_icon(hwnd, state_ptr);
            // SAFETY: Clear user data and free the boxed `TrayWindowState` once.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let boxed = Box::from_raw(state_ptr);
                if boxed.owns_icon && !boxed.icon.is_invalid() {
                    let _ = DestroyIcon(boxed.icon);
                }
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
    }

    // SAFETY: Default handling for all standard Win32 window messages.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run_tray_thread(shared: Arc<TrayShared>, icon_path: Option<&str>) {
    let class_name = w!("OpenXiaomiBudsTrayHost");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wnd_proc),
        lpszClassName: class_name,
        ..Default::default()
    };
    // SAFETY: `wc` has a static class name and valid window procedure.
    unsafe {
        let _ = RegisterClassW(&raw const wc);
    }

    // SAFETY: Creates a hidden top-level window (no `WS_VISIBLE`) owned by this worker thread.
    // Using `None` instead of `HWND_MESSAGE` ensures `HWND_BROADCAST` `TaskbarCreated` messages
    // reach this window if `explorer.exe` restarts.
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }) else {
        return;
    };

    let (icon, owns_icon) = load_tray_icon(icon_path);
    // SAFETY: Constant NUL-terminated shell broadcast message name.
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if taskbar_created_msg != 0 {
        // Allow `TaskbarCreated` broadcasts through UIPI if the app ever runs elevated.
        // SAFETY: `hwnd` is a valid window owned by this thread.
        unsafe {
            let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created_msg, MSGFLT_ALLOW, None);
        }
    }
    let shared_for_exit = Arc::clone(&shared);
    let state = Box::new(TrayWindowState {
        shared,
        icon,
        owns_icon,
        tray_added: false,
        retry_attempts: None,
        hotkey_registered: false,
        taskbar_created_msg,
        menu_state: MenuState::Idle,
        last_toggle_at: None,
    });
    let state_ptr = Box::into_raw(state);
    // SAFETY: Store `state_ptr` in `GWLP_USERDATA`; reclaimed in `WM_NCDESTROY`.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }
    // Publish `hwnd` before checking `force_exit` and initial sync so `TrayController::drop`
    // either observes `hwnd` and posts `WM_QUIT_WORKER` or we observe `force_exit` below.
    shared_for_exit
        .tray_hwnd
        .store(hwnd.0 as isize, Ordering::SeqCst);
    if shared_for_exit.force_exit.load(Ordering::SeqCst) {
        // SAFETY: Reclaims `state_ptr` via `WM_NCDESTROY` and posts `WM_QUIT`.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    } else {
        // SAFETY: `state_ptr` is owned by this thread until `WM_NCDESTROY` runs on the message loop.
        // `sync_tray_icon` invokes `Shell_NotifyIconW`, which may pump `WM_QUIT_WORKER` / `WM_NCDESTROY`
        // and free `state_ptr`, so re-verify `GWLP_USERDATA` before dereferencing it.
        unsafe {
            sync_tray_icon(hwnd, state_ptr);
            let live_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWindowState;
            if live_ptr == state_ptr {
                sync_hotkey(hwnd, &mut *state_ptr);
            }
        }
    }

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message loop for this thread's hidden top-level tray window;
    // exit on both `0` (WM_QUIT) and `-1` (error).
    unsafe {
        while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    shared_for_exit.tray_hwnd.store(0, Ordering::Release);
}
