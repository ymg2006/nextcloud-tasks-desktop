//! Use the existing GPUI window thread for Explorer callbacks. Only hide while Explorer has a working icon.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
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
const SYNC_TIMER: usize = 0x5452;

use std::{
    cell::{Cell, RefCell},
    path::Path,
};

#[derive(Clone, Copy)]
pub enum OptionKey {
    Minimize,
    Close,
    Startup,
    KeepSettings,
}
impl OptionKey {
    fn file(self) -> &'static str {
        match self {
            Self::Minimize => "minimize-to-tray",
            Self::Close => "close-to-tray",
            Self::KeepSettings => "reset-settings-on-uninstall",
            Self::Startup => "show-window-on-startup",
        }
    }
    pub fn enabled(self, db: Option<&Path>) -> bool {
        db.and_then(Path::parent).is_some_and(|dir| {
            let present = dir.join(self.file()).is_file();
            if matches!(self, Self::Startup | Self::KeepSettings) {
                !present
            } else {
                present
            }
        })
    }
    pub fn toggle(self, db: Option<&Path>) -> std::io::Result<()> {
        let path = db.ok_or_else(|| std::io::Error::other("Local database unavailable"))?;
        let next = !self.enabled(db);
        super::set_flag(
            path,
            self.file(),
            if matches!(self, Self::Startup | Self::KeepSettings) {
                !next
            } else {
                next
            },
        )?;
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
    static ROUND_PENDING: Cell<bool> = const { Cell::new(false) };
    static DRAWING_MENU: Cell<bool> = const { Cell::new(false) };
    static CAN_CREATE: Cell<bool> = const { Cell::new(false) };
    static READY: Cell<bool> = const { Cell::new(false) };
    static STATUS: Cell<Option<bool>> = const { Cell::new(None) };
    static SYNCING: Cell<bool> = const { Cell::new(false) };
    static SYNC_FRAME: Cell<u32> = const { Cell::new(0) };
    static WINDOW: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    static MINIMIZE: Cell<bool> = const { Cell::new(false) };
    static CLOSE: Cell<bool> = const { Cell::new(false) };
    static ACTIONS: RefCell<Option<async_channel::Sender<Action>>> = const { RefCell::new(None) };
}
pub fn ready() -> bool {
    READY.get()
}

pub fn connection_status(status: Option<bool>) {
    if STATUS.replace(status) != status && READY.get() {
        unsafe {
            notify(WINDOW.get(), NIM_MODIFY);
        }
    }
}
pub fn syncing(active: bool) {
    if SYNCING.replace(active) != active && READY.get() {
        unsafe {
            let hwnd = WINDOW.get();
            if active {
                SYNC_FRAME.set(0);
                SetTimer(hwnd, SYNC_TIMER, 100, None);
            } else {
                KillTimer(hwnd, SYNC_TIMER);
            }
            notify(hwnd, NIM_MODIFY);
        }
    }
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

pub fn hide_on_startup(window: &gpui::Window, db: Option<&Path>) {
    if READY.get()
        && OptionKey::Startup.enabled(db)
        && let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(handle) = handle.as_raw()
    {
        unsafe {
            ShowWindow(handle.hwnd.get() as HWND, SW_HIDE);
        }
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
    WINDOW.set(hwnd);
    ACTIONS.replace(Some(actions));
    READY.set(true);
    true
}

unsafe fn notify(hwnd: HWND, event: NOTIFY_ICON_MESSAGE) -> bool {
    let rendered = unsafe { status_icon() };
    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uCallbackMessage: CALLBACK,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        hIcon: rendered,
        ..Default::default()
    };
    let tooltip = format!(
        "{} · {}",
        super::APP_TITLE,
        if SYNCING.get() {
            "Syncing"
        } else {
            match STATUS.get() {
                Some(true) => "Connected",
                Some(false) => "Disconnected",
                None => "Checking connection…",
            }
        }
    );
    for (unit, value) in icon.szTip.iter_mut().zip(tooltip.encode_utf16()) {
        *unit = value;
    }
    let result = unsafe { !icon.hIcon.is_null() && Shell_NotifyIconW(event, &icon) != 0 };
    if !rendered.is_null() {
        unsafe {
            DestroyIcon(rendered);
        }
    }
    result
}

// Draw in a 16-unit square, sampling each pixel four times per axis for small tray sizes.
fn render_icon(pixels: &mut [u32], size: usize, connected: bool, frame: Option<u32>) {
    let (sin, cos) = (frame.unwrap_or(0) as f32 * std::f32::consts::TAU / 16.0).sin_cos();
    let scale = 16.0 / size as f32;
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let left = (index % size) as f32 * scale - 8.0;
        let top = (index / size) as f32 * scale - 8.0;
        let mut coverage = 0u32;
        let mut white = 0u32;
        for i in 0..4 {
            for j in 0..4 {
                let x = left + (i as f32 + 0.5) * scale / 4.0;
                let y = top + (j as f32 + 0.5) * scale / 4.0;
                let dx = (x.abs() - 4.5).max(0.0);
                let dy = (y.abs() - 4.5).max(0.0);
                if dx * dx + dy * dy > 3.25 * 3.25 {
                    continue;
                }
                coverage += 1;
                let glyph = if frame.is_some() {
                    // Rotate the sample back, then reflect the opposite arrow through the centre.
                    let (mut u, mut v) = (x * cos + y * sin, y * cos - x * sin);
                    if v > 0.0 {
                        (u, v) = (-u, -v);
                    }
                    let arc = (3.3..=5.1).contains(&u.hypot(v)) && v < -2.25 && u < 3.4;
                    let head = (0.8..=5.2).contains(&u) && v >= -u && v <= -0.8;
                    arc || head
                } else {
                    let row = (y - (y / 4.0).round().clamp(-1.0, 1.0) * 4.0).abs();
                    (x + 4.0).hypot(row) <= 1.15 || (x - x.clamp(-0.2, 4.5)).hypot(row) <= 0.95
                };
                white += u32::from(glyph);
            }
        }
        // Windows expects premultiplied BGRA, including at the transparent corners.
        let shade = |level: u32| ((coverage - white) * level + white * 255) / 16;
        let (r, g, b) = if connected || frame.is_some() {
            (0, (123.0 - top * 4.0) as u32, (186.0 - top * 2.5) as u32)
        } else {
            (120, 120, 120)
        };
        *pixel = (coverage * 255 / 16) << 24 | shade(r) << 16 | shade(g) << 8 | shade(b);
    }
}

unsafe fn status_icon() -> HICON {
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = size;
        info.bmiHeader.biHeight = -size;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            std::ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() {
            return std::ptr::null_mut();
        }
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
        render_icon(
            pixels,
            size as usize,
            STATUS.get() == Some(true),
            SYNCING.get().then(|| SYNC_FRAME.get()),
        );
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        let icon = if mask.is_null() {
            std::ptr::null_mut()
        } else {
            let data = ICONINFO {
                fIcon: 1,
                hbmMask: mask,
                hbmColor: bitmap,
                ..Default::default()
            };
            let icon = CreateIconIndirect(&data);
            DeleteObject(mask);
            icon
        };
        DeleteObject(bitmap);
        icon
    }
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
        if msg == WM_TIMER && wp == SYNC_TIMER && SYNCING.get() {
            SYNC_FRAME.set((SYNC_FRAME.get() + 1) % 16);
            notify(hwnd, NIM_MODIFY);
            return 0;
        }
        if msg == WM_ENTERIDLE
            && wp == MSGF_MENU as usize
            && lp != 0
            && ROUND_PENDING.replace(false)
        {
            round_menu(lp as HWND);
        }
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
            KillTimer(hwnd, SYNC_TIMER);
            SYNCING.set(false);
            READY.set(false);
            WINDOW.set(std::ptr::null_mut());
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

// WM_ENTERIDLE supplies the popup HWND after Windows has sized it. Clip
// only this popup, once per opening, leaving native menu interaction intact.
unsafe fn round_menu(popup: HWND) {
    unsafe {
        let mut class = [0u16; 16];
        let length = GetClassNameW(popup, class.as_mut_ptr(), class.len() as i32);
        if !class[..length as usize]
            .iter()
            .copied()
            .eq("#32768".encode_utf16())
        {
            return;
        }
        let mut bounds = RECT::default();
        if GetWindowRect(popup, &mut bounds) == 0 {
            return;
        }
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        let diameter = 18 * GetDpiForWindow(popup).max(96) as i32 / 96;
        // Clip the two-pixel square frame painted by the native popup.
        let inset = 2;
        let region = CreateRoundRectRgn(
            inset,
            inset,
            width + 1 - inset,
            height + 1 - inset,
            diameter,
            diameter,
        );
        // Windows owns the region only after SetWindowRgn succeeds.
        if !region.is_null() && SetWindowRgn(popup, region, 1) == 0 {
            DeleteObject(region);
        }
    }
}

// Keep the Win32 menu's keyboard handling and accessible labels. Let Windows
// paint high-contrast menus itself.
fn use_themed_menu() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    (unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        ) != 0
    }) && contrast.dwFlags & HCF_HIGHCONTRASTON == 0
}

// Win32 COLORREF uses BGR order.
fn menu_color(light: u32, dark: u32) -> u32 {
    if LIGHT.get() { light } else { dark }
}
fn background_color() -> u32 {
    menu_color(0xffffff, 0x2d241d)
}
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
        SetDCBrushColor(dc, background_color());
        FillRect(dc, &rect, GetStockObject(DC_BRUSH));
        if highlighted {
            let pad = 3 * dpi / 96;
            let diameter = 10 * dpi / 96;
            SetDCBrushColor(dc, menu_color(0xffe9dc, 0x76472b));
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SelectObject(dc, GetStockObject(NULL_PEN));
            RoundRect(
                dc,
                rect.left + pad,
                rect.top + pad,
                rect.right - pad,
                rect.bottom - pad,
                diameter,
                diameter,
            );
        }
        if item.itemID == 3 {
            let mut line = rect;
            line.left += 8 * dpi / 96;
            line.right -= 8 * dpi / 96;
            line.bottom = line.top + 1;
            SetDCBrushColor(dc, menu_color(0xe2d4c8, 0x58493c));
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
        SetTextColor(
            dc,
            if disabled {
                menu_color(0x887568, 0xa99b90)
            } else {
                menu_color(0x352518, 0xfff6f1)
            },
        );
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
        AppendMenuW(menu, MF_STRING, 1, w!("Open NextTasks"));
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
        let themed = use_themed_menu();
        if !themed {
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        }
        AppendMenuW(menu, MF_STRING, 3, w!("Quit"));
        let mut background = std::ptr::null_mut();
        if themed {
            background = CreateSolidBrush(background_color());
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
        ROUND_PENDING.set(DRAWING_MENU.get());
        let action = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        ROUND_PENDING.set(false);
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
    fn icon_pixels() -> Vec<u32> {
        unsafe {
            let icon = status_icon();
            assert!(!icon.is_null());
            let mut info = ICONINFO::default();
            assert_ne!(GetIconInfo(icon, &mut info), 0);
            let mut bitmap = BITMAP::default();
            assert_ne!(
                GetObjectW(
                    info.hbmColor,
                    size_of::<BITMAP>() as i32,
                    (&mut bitmap as *mut BITMAP).cast()
                ),
                0
            );
            let mut data = vec![0u32; (bitmap.bmWidth * bitmap.bmHeight) as usize];
            let bytes = (data.len() * 4) as i32;
            assert_eq!(
                GetBitmapBits(info.hbmColor, bytes, data.as_mut_ptr().cast()),
                bytes
            );
            DeleteObject(info.hbmColor);
            DeleteObject(info.hbmMask);
            DestroyIcon(icon);
            data
        }
    }

    #[test]
    fn tray_icons_follow_connection_and_sync_activity() {
        connection_status(Some(true));
        let online = icon_pixels();
        assert!(online.iter().any(|p| p & 255 != (p >> 16) & 255));
        connection_status(Some(false));
        let offline = icon_pixels();
        assert!(
            offline
                .iter()
                .all(|p| p & 255 == (p >> 8) & 255 && p & 255 == (p >> 16) & 255)
        );
        assert!(offline.contains(&0xffffffff));
        connection_status(None);
        assert_eq!(offline, icon_pixels());
        syncing(true);
        let first = icon_pixels();
        assert_ne!(first, online);
        SYNC_FRAME.set(1);
        assert_ne!(first, icon_pixels());
        connection_status(Some(true));
        syncing(false);
        assert_eq!(online, icon_pixels());
        connection_status(None);
    }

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
        assert!(OptionKey::KeepSettings.enabled(path));
        OptionKey::KeepSettings.toggle(path).unwrap();
        assert!(dir.path().join("reset-settings-on-uninstall").is_file());
        assert!(!OptionKey::KeepSettings.enabled(path));
        OptionKey::KeepSettings.toggle(path).unwrap();
        assert!(OptionKey::KeepSettings.enabled(path));
        assert!(OptionKey::Startup.enabled(path));
        OptionKey::Startup.toggle(path).unwrap();
        assert!(!OptionKey::Startup.enabled(path));
        load(None);
        load(path);
        assert!(!OptionKey::Startup.enabled(path));
        OptionKey::Startup.toggle(path).unwrap();
        assert!(OptionKey::Startup.enabled(path));
    }
}
