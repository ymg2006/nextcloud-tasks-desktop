//! Use the existing GPUI window thread for Explorer callbacks. Only hide while Explorer has a working icon.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Controls::{
                DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU,
            },
            HiDpi::GetDpiForWindow,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const CALLBACK: u32 = WM_APP + 0x451;
const ID: usize = 0x5441534b;

use std::{
    cell::{Cell, RefCell},
    path::Path,
};

#[derive(Clone, Copy)]
pub enum OptionKey {
    Minimize,
    Close,
}
impl OptionKey {
    fn file(self) -> &'static str {
        match self {
            Self::Minimize => "minimize-to-tray",
            Self::Close => "close-to-tray",
        }
    }
    pub fn enabled(self, db: Option<&Path>) -> bool {
        db.and_then(Path::parent)
            .is_some_and(|dir| dir.join(self.file()).is_file())
    }
    pub fn toggle(self, db: Option<&Path>) -> std::io::Result<()> {
        let path = db.ok_or_else(|| std::io::Error::other("Local database unavailable"))?;
        super::set_flag(path, self.file(), !self.enabled(db))?;
        load(db);
        Ok(())
    }
}

pub enum Action {
    NewTask,
    Settings,
}

// The application has one main window. All access, including subclass callbacks,
// stays on its UI thread. Never hold a borrow across a Windows call.
thread_local! {
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    static DRAWING_MENU: Cell<bool> = const { Cell::new(false) };
    static CAN_CREATE: Cell<bool> = const { Cell::new(false) };
    static READY: Cell<bool> = const { Cell::new(false) };
    static MINIMIZE: Cell<bool> = const { Cell::new(false) };
    static CLOSE: Cell<bool> = const { Cell::new(false) };
    static ACTIONS: RefCell<Option<async_channel::Sender<Action>>> = const { RefCell::new(None) };
}
pub fn update_menu(light: bool, value: bool) {
    LIGHT.set(light);
    CAN_CREATE.set(value);
}

fn load(db: Option<&Path>) {
    MINIMIZE.set(OptionKey::Minimize.enabled(db));
    CLOSE.set(OptionKey::Close.enabled(db));
}

pub fn restore(window: &gpui::Window) {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(handle) = handle.as_raw()
    {
        // GPUI activates minimized windows, but the tray also supports SW_HIDE.
        unsafe { show(handle.hwnd.get() as HWND) };
    }
}

pub fn install(
    window: &gpui::Window,
    db: Option<&Path>,
    actions: async_channel::Sender<Action>,
) -> bool {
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
    load(db);
    ACTIONS.replace(Some(actions));
    READY.set(true);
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
        if DRAWING_MENU.get() && wp == 0 && lp != 0 {
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            if msg == WM_MEASUREITEM {
                let item = &mut *(lp as *mut MEASUREITEMSTRUCT);
                if item.CtlType == ODT_MENU {
                    item.itemWidth = (200 * dpi / 96) as u32;
                    item.itemHeight = (32 * dpi / 96) as u32;
                    return 1;
                }
            } else if msg == WM_DRAWITEM {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                if item.CtlType == ODT_MENU {
                    draw_item(item, dpi);
                    return 1;
                }
            }
        }
        if msg == WM_NCDESTROY {
            READY.set(false);
            ACTIONS.take();
            notify(hwnd, NIM_DELETE);
            RemoveWindowSubclass(hwnd, Some(callback), id);
        } else if msg as usize == restart {
            READY.set(notify(hwnd, NIM_ADD));
            if !READY.get() && IsWindowVisible(hwnd) == 0 {
                show(hwnd);
            }
        } else if READY.get() {
            if (msg == WM_CLOSE && CLOSE.get())
                || (msg == WM_SYSCOMMAND && wp & 0xfff0 == SC_MINIMIZE as usize && MINIMIZE.get())
            {
                ShowWindow(hwnd, SW_HIDE);
                return 0;
            }
            // Some shells minimize through ShowWindow instead of WM_SYSCOMMAND.
            if msg == WM_SIZE
                && wp == SIZE_MINIMIZED as usize
                && MINIMIZE.get()
                && IsWindowVisible(hwnd) != 0
            {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        if msg == CALLBACK && wp == 1 {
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

// Keep the Win32 menu's keyboard handling and accessible labels. Let Windows
// paint high-contrast menus and the default light menu itself.
fn use_dark_menu() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    !LIGHT.get()
        && unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&raw mut contrast).cast(),
                0,
            ) != 0
        }
        && contrast.dwFlags & HCF_HIGHCONTRASTON == 0
}

// Win32 COLORREF uses BGR order.
const BACKGROUND: u32 = 0x2d241d;
unsafe fn draw_item(item: &DRAWITEMSTRUCT, dpi: i32) {
    unsafe {
        let disabled = item.itemState & (ODS_DISABLED | ODS_GRAYED) != 0;
        let highlighted = item.itemState & ODS_SELECTED != 0 && !disabled;
        let dc = item.hDC;
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let mut rect = item.rcItem;
        SetDCBrushColor(dc, if highlighted { 0x76472b } else { BACKGROUND });
        FillRect(dc, &rect, GetStockObject(DC_BRUSH));
        if item.itemID == 3 {
            let mut line = rect;
            line.left += 8 * dpi / 96;
            line.right -= 8 * dpi / 96;
            line.bottom = line.top + 1;
            SetDCBrushColor(dc, 0x58493c);
            FillRect(dc, &line, GetStockObject(DC_BRUSH));
        }
        rect.left += 14 * dpi / 96;
        let mut text = [0u16; 128];
        let length = GetMenuStringW(
            item.hwndItem as HMENU,
            item.itemID,
            text.as_mut_ptr(),
            text.len() as i32,
            MF_BYCOMMAND,
        );
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, if disabled { 0xa99b90 } else { 0xfff6f1 });
        DrawTextW(
            dc,
            text.as_ptr(),
            length,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        RestoreDC(dc, saved);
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
        AppendMenuW(menu, MF_STRING, 1, w!("Open Nextcloud Tasks"));
        AppendMenuW(
            menu,
            if CAN_CREATE.get() {
                MF_STRING
            } else {
                MF_GRAYED
            },
            4,
            w!("New task"),
        );
        AppendMenuW(menu, MF_STRING, 5, w!("Settings"));
        if IsWindowVisible(hwnd) != 0 {
            AppendMenuW(menu, MF_STRING, 2, w!("Hide to tray"));
        }
        let dark = use_dark_menu();
        if !dark {
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        }
        AppendMenuW(menu, MF_STRING, 3, w!("Quit"));
        let mut background = std::ptr::null_mut();
        if dark {
            background = CreateSolidBrush(BACKGROUND);
            let info = MENUINFO {
                cbSize: size_of::<MENUINFO>() as u32,
                fMask: MIM_BACKGROUND,
                hbrBack: background,
                ..Default::default()
            };
            if !background.is_null() && SetMenuInfo(menu, &info) != 0 {
                DRAWING_MENU.set(true);
                let style = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_FTYPE,
                    fType: MFT_OWNERDRAW,
                    ..Default::default()
                };
                for id in [1, 2, 3, 4, 5] {
                    SetMenuItemInfoW(menu, id, 0, &style);
                }
            }
        }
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
        DRAWING_MENU.set(false);
        DestroyMenu(menu);
        if !background.is_null() {
            DeleteObject(background);
        }
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match action {
            1 => show(hwnd),
            2 => {
                ShowWindow(hwnd, SW_HIDE);
            }
            3 => {
                CLOSE.set(false);
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            4 | 5 => {
                show(hwnd);
                ACTIONS.with_borrow(|sender| {
                    if let Some(sender) = sender {
                        let _ = sender.try_send(if action == 4 {
                            Action::NewTask
                        } else {
                            Action::Settings
                        });
                    }
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tray_preferences_are_independent_and_survive_reload() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.db");
        let path = Some(db.as_path());
        load(path);
        assert!(!MINIMIZE.get() && !CLOSE.get());
        OptionKey::Close.toggle(path).unwrap();
        assert!(!MINIMIZE.get() && CLOSE.get());
        OptionKey::Minimize.toggle(path).unwrap();
        load(None);
        load(path);
        assert!(MINIMIZE.get() && CLOSE.get());
        OptionKey::Close.toggle(path).unwrap();
        assert!(MINIMIZE.get() && !CLOSE.get());
        assert!(OptionKey::Minimize.toggle(None).is_err());
        assert!(MINIMIZE.get());
    }
}
