#![windows_subsystem = "windows"]

mod convert;
mod http;
mod input;
mod panel;
mod update;
use input::hotkey::{self, Binding, Settings};
use std::{
    path::Path,
    ptr::{null, null_mut},
    sync::OnceLock,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CLASS: *const u16 = w!("BreakSwitcher.Tray");
const TRAY: u32 = WM_APP + 1;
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
            None => (1, "Другая раскладка"),
        };
        let paused = input::paused();
        let resource = if paused { resource + 3 } else { resource };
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
        let status = if paused { "На паузе · " } else { "" };
        let tip = format!(
            "BreakSwitcher {} · {status}{label}",
            env!("CARGO_PKG_VERSION")
        );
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

struct Running {
    binding: Binding,
    watch: input::Watch,
}

impl Running {
    fn start(hwnd: HWND) -> Result<Self, *const u16> {
        let binding = Binding::register(hwnd, hotkey::current())?;
        input::set_paused(false);
        Ok(Self {
            binding,
            watch: input::Watch::start(hwnd),
        })
    }
}

fn apply_settings(
    hwnd: HWND,
    dir: &Path,
    choice: Settings,
    running: Option<&mut Running>,
) -> Result<(), *const u16> {
    if choice == hotkey::settings() {
        return Ok(());
    }
    // Прежнее сочетание остаётся за нами до успешной записи настройки.
    let binding = (choice.shortcut != hotkey::current())
        .then(|| Binding::register(hwnd, choice.shortcut))
        .transpose()?;
    choice.save(dir).map_err(|_| {
        w!("Не удалось сохранить настройку. Проверьте права на запись в папку программы.")
    })?;
    if let (Some(active), Some(binding)) = (running, binding) {
        active.binding = binding;
    }
    hotkey::select(choice);
    Ok(())
}

fn refresh_tray(hwnd: HWND) {
    unsafe {
        let action = if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
            NIM_ADD
        } else {
            NIM_MODIFY
        };
        tray(hwnd, action);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER if wp == LAYOUT_TIMER && GetForegroundWindow() != hwnd => {
                refresh_tray(hwnd);
            }
            TRAY if lp as u32 == WM_RBUTTONUP => {
                PostMessageW(hwnd, WM_COMMAND, panel::MENU, 0);
            }
            TRAY if lp as u32 == WM_LBUTTONUP => {
                PostMessageW(hwnd, WM_COMMAND, panel::OPEN, 0);
            }
            WM_DESTROY => {
                KillTimer(hwnd, LAYOUT_TIMER);
                input::set_paused(true);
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
        let exe =
            std::env::current_exe().map_err(|_| w!("Не удалось определить путь к программе."))?;
        let dir = exe
            .parent()
            .ok_or(w!("Не удалось определить папку программы."))?;
        let title: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(exe.as_os_str())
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
        hotkey::select(Settings::load(dir));
        let mut updater = update::Updater::new(dir);
        let dialog = panel::create(hwnd, updater.status());
        if dialog.is_null() {
            DestroyWindow(hwnd);
            return Err(w!("Не удалось создать окно управления."));
        }
        let mut running = match Running::start(hwnd) {
            Ok(active) => Some(active),
            Err(reason) => {
                input::set_paused(true);
                panel::update(dialog);
                panel::feedback(dialog, reason);
                panel::show(dialog);
                None
            }
        };
        if !tray(hwnd, NIM_ADD) || SetTimer(hwnd, LAYOUT_TIMER, 250, None) == 0 {
            DestroyWindow(hwnd);
            return Err(w!("Не удалось добавить значок в область уведомлений."));
        }
        updater.tick(false);
        panel::update_check(dialog, updater.status());
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            let timer = message.hwnd == hwnd
                && message.message == WM_TIMER
                && message.wParam == LAYOUT_TIMER;
            if timer {
                let previous = updater.status();
                updater.tick(false);
                if updater.status() != previous {
                    panel::update_check(dialog, updater.status());
                }
            }
            if let Some(active) = &mut running {
                if message.message == input::REFRESH || timer {
                    active.watch.refresh();
                }
                if message.hwnd == hwnd {
                    active.binding.handle(&message, dialog);
                }
            }
            if message.message == input::REFRESH {
                continue;
            }
            if message.hwnd == hwnd && message.message == WM_COMMAND {
                match message.wParam {
                    panel::MENU => panel::menu(hwnd, updater.status()),
                    panel::OPEN => panel::show(dialog),
                    panel::CHECK if updater.status().can_check() => {
                        updater.tick(true);
                        panel::update_check(dialog, updater.status());
                    }
                    panel::APPLY => {
                        match apply_settings(hwnd, dir, panel::settings(dialog), running.as_mut()) {
                            Ok(()) => {
                                panel::reset_settings(dialog);
                                panel::update(dialog);
                                if running.is_none() {
                                    panel::feedback(
                                        dialog,
                                        w!(
                                            "Сохранено. Нажмите «Запустить», чтобы включить исправление."
                                        ),
                                    );
                                }
                            }
                            Err(reason) => panel::feedback(dialog, reason),
                        }
                    }
                    panel::TOGGLE => {
                        if running.is_some() {
                            input::set_paused(true);
                            running = None;
                        } else {
                            match Running::start(hwnd) {
                                Ok(active) => running = Some(active),
                                Err(reason) => {
                                    panel::feedback(dialog, reason);
                                    panel::show(dialog);
                                    continue;
                                }
                            }
                        }
                        panel::update(dialog);
                        refresh_tray(hwnd);
                    }
                    panel::EXIT => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                continue;
            }
            if IsWindowVisible(dialog) != 0 && IsDialogMessageW(dialog, &message) != 0 {
                continue;
            }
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
