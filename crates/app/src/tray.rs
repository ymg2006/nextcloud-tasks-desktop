//! Use the existing GPUI window thread for Explorer callbacks. Closing still exits.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CALLBACK: u32 = WM_APP + 0x451;
const ID: usize = 0x5441534b;

pub fn restore(window: &gpui::Window) {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(handle) = handle.as_raw()
    {
        // GPUI activates minimized windows, but the tray also supports SW_HIDE.
        unsafe { show(handle.hwnd.get() as HWND) };
    }
}

pub fn install(window: &gpui::Window) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return false;
    };
    let hwnd = handle.hwnd.get() as HWND;
    // The subclass holds no Rust references and is removed on WM_NCDESTROY.
    unsafe {
        let restart = RegisterWindowMessageW(w!("TaskbarCreated"));
        if restart == 0 || SetWindowSubclass(hwnd, Some(callback), ID, restart as usize) == 0 {
            return false;
        }
        if !notify(hwnd, NIM_ADD) {
            RemoveWindowSubclass(hwnd, Some(callback), ID);
            return false;
        }
    }
    true
}

unsafe fn notify(hwnd: HWND, event: NOTIFY_ICON_MESSAGE) -> bool {
    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uCallbackMessage: CALLBACK,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        // Resource 1 is the shared application icon, owned by the module.
        hIcon: unsafe { LoadIconW(GetModuleHandleW(std::ptr::null()), 1usize as _) },
        ..Default::default()
    };
    for (unit, value) in icon.szTip.iter_mut().zip("Nextcloud Tasks".encode_utf16()) {
        *unit = value;
    }
    unsafe { !icon.hIcon.is_null() && Shell_NotifyIconW(event, &icon) != 0 }
}

unsafe fn show(hwnd: HWND) {
    unsafe {
        ShowWindow(
            hwnd,
            if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    restart: usize,
) -> LRESULT {
    // All handles are used on the owning UI thread. Explorer can restart while hidden.
    unsafe {
        if msg == WM_NCDESTROY {
            notify(hwnd, NIM_DELETE);
            RemoveWindowSubclass(hwnd, Some(callback), id);
        } else if msg as usize == restart {
            if !notify(hwnd, NIM_ADD) && IsWindowVisible(hwnd) == 0 {
                show(hwnd);
            }
        } else if msg == CALLBACK && wp == 1 {
            match lp as u32 {
                WM_LBUTTONUP => show(hwnd),
                WM_RBUTTONUP => menu(hwnd),
                _ => {}
            }
            return 0;
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe fn menu(hwnd: HWND) {
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, 1, w!("Show tasks"));
        AppendMenuW(menu, MF_STRING, 2, w!("Hide to tray"));
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, 3, w!("Quit"));
        SetForegroundWindow(hwnd);
        let action = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match action {
            1 => show(hwnd),
            2 => {
                ShowWindow(hwnd, SW_HIDE);
            }
            3 => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            _ => {}
        }
    }
}
