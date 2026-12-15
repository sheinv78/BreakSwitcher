#![windows_subsystem = "windows"]

mod convert;
mod http;
mod input;
mod update;
use std::{
    ptr::{null, null_mut},
    sync::OnceLock,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CLASS: *const u16 = w!("BreakSwitcher.Tray");
const TRAY: u32 = WM_APP + 1;
const HOTKEY: i32 = 1;
const LAYOUT_TIMER: usize = 1;
static RESTART: OnceLock<u32> = OnceLock::new();

fn tray(hwnd: HWND, operation: NOTIFY_ICON_MESSAGE) -> bool {
    unsafe {
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        if operation == NIM_DELETE {
            return Shell_NotifyIconW(NIM_DELETE, &icon) != 0;
        }
        let (resource, label) = match input::active_layout() {
            Some(convert::Layout::Russian) => (2, "RU"),
            Some(convert::Layout::English) => (3, "ENG"),
            None => (1, "Pause/Break"),
        };
        // В окне храним номер последнего значка, принятого Проводником.
        if operation == NIM_MODIFY && GetWindowLongPtrW(hwnd, GWLP_USERDATA) == resource {
            return true;
        }
        icon.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        icon.uCallbackMessage = TRAY;
        icon.hIcon = LoadImageW(
            GetModuleHandleW(null()),
            resource as _,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        );
        let tip = format!("BreakSwitcher {} · {label}", env!("CARGO_PKG_VERSION"));
        for (dst, src) in icon.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        if icon.hIcon.is_null() || Shell_NotifyIconW(operation, &icon) == 0 {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return false;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, resource);
        true
    }
}

fn menu(hwnd: HWND) {
    unsafe {
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
        let popup = CreatePopupMenu();
        if popup.is_null() {
            return;
        }
        AppendMenuW(popup, MF_STRING, 1, w!("Выход"));
        SetForegroundWindow(hwnd);
        let action = TrackPopupMenu(
            popup,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            cursor.x,
            cursor.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(popup);
        PostMessageW(hwnd, if action == 1 { WM_CLOSE } else { WM_NULL }, 0, 0);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY if wp == HOTKEY as usize => input::on_break(),
            WM_TIMER if wp == LAYOUT_TIMER && GetForegroundWindow() != hwnd => {
                let action = if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    NIM_ADD
                } else {
                    NIM_MODIFY
                };
                tray(hwnd, action);
            }
            TRAY if matches!(lp as u32, WM_RBUTTONUP | WM_LBUTTONUP) => menu(hwnd),
            WM_DESTROY => {
                KillTimer(hwnd, LAYOUT_TIMER);
                UnregisterHotKey(hwnd, HOTKEY);
                tray(hwnd, NIM_DELETE);
                PostQuitMessage(0);
            }
            _ if msg != 0 && RESTART.get() == Some(&msg) => {
                tray(hwnd, NIM_ADD);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

fn run() -> Result<(), *const u16> {
    unsafe {
        if !FindWindowW(CLASS, null()).is_null() {
            return Ok(());
        }
        SetProcessDPIAware();
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(w!("Не удалось зарегистрировать окно."));
        }
        RESTART.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated")));
        let title: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(
            std::env::current_exe()
                .map_err(|_| w!("Не удалось определить путь к программе."))?
                .as_os_str(),
        )
        .chain([0])
        .collect();
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(w!("Не удалось создать окно."));
        }
        if RegisterHotKey(hwnd, HOTKEY, MOD_NOREPEAT, VK_PAUSE as u32) == 0 {
            DestroyWindow(hwnd);
            return Err(w!(
                "Не удалось занять Pause/Break. Закройте другие переключатели раскладки и запустите BreakSwitcher снова."
            ));
        }
        if !tray(hwnd, NIM_ADD) || SetTimer(hwnd, LAYOUT_TIMER, 250, None) == 0 {
            DestroyWindow(hwnd);
            return Err(w!("Не удалось добавить значок в область уведомлений."));
        }
        update::start();
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        Ok(())
    }
}

fn main() {
    if let Err(message) = run() {
        unsafe {
            MessageBoxW(
                null_mut(),
                message,
                w!("BreakSwitcher"),
                MB_OK | MB_ICONWARNING,
            );
        }
        std::process::exit(1);
    }
}
