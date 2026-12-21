mod recording;

use std::cell::Cell;
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{BST_CHECKED, CheckDlgButton, IsDlgButtonChecked},
            Input::KeyboardAndMouse::EnableWindow,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    input::{
        self,
        hotkey::{self, PAUSE, Shortcut},
    },
    update::Status,
};

// Номера диалога и его элементов заданы в ресурсе DIALOGEX.
const DIALOG: usize = 100;
const STATUS: i32 = 101;
const HINT: i32 = 102;
pub const TOGGLE: usize = 103;
pub const EXIT: usize = 104;
pub const OPEN: usize = 105;
const SYMBOL: i32 = 106;
pub const CHECK: usize = 107;
const CHECK_STATUS: i32 = 108;
const CHECK_TITLE: i32 = 109;
const DIALOG_WITH_UPDATES: usize = 110;
pub const MENU: usize = 111;
const RESET: usize = 112;
const SOUND: i32 = 113;
const FIELD: i32 = 115;
const HELP: i32 = 116;
pub const APPLY: usize = 117;

thread_local! {
    static CHOICE: Cell<Shortcut> = const { Cell::new(PAUSE) };
}

fn toggle_label() -> PCWSTR {
    if input::paused() {
        w!("Запустить")
    } else {
        w!("Пауза")
    }
}

fn create_menu(status: Status) -> HMENU {
    unsafe {
        let popup = CreatePopupMenu();
        if !popup.is_null() {
            let title: Vec<u16> = concat!("BreakSwitcher ", env!("CARGO_PKG_VERSION"), "\0")
                .encode_utf16()
                .collect();
            AppendMenuW(popup, MF_STRING, OPEN, title.as_ptr());
            SetMenuDefaultItem(popup, OPEN as u32, 0);
            AppendMenuW(popup, MF_SEPARATOR, 0, null());
            AppendMenuW(popup, MF_STRING, TOGGLE, toggle_label());
            if status != Status::Disabled {
                let flags = if status.can_check() {
                    MF_STRING
                } else {
                    MF_GRAYED
                };
                AppendMenuW(popup, flags, CHECK, w!("Проверить обновления"));
            }
            AppendMenuW(popup, MF_STRING, EXIT, w!("Выход"));
        }
        popup
    }
}

pub fn menu(owner: HWND, status: Status) {
    unsafe {
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
        let popup = create_menu(status);
        if popup.is_null() {
            return;
        }
        SetForegroundWindow(owner);
        let action = TrackPopupMenu(
            popup,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            cursor.x,
            cursor.y,
            0,
            owner,
            null(),
        );
        DestroyMenu(popup);
        PostMessageW(owner, WM_NULL, 0, 0);
        if action as usize == CHECK {
            PostMessageW(owner, WM_COMMAND, OPEN, 0);
        }
        if action != 0 {
            PostMessageW(owner, WM_COMMAND, action as usize, 0);
        }
    }
}

pub fn update_check(dialog: HWND, status: Status) {
    unsafe {
        let button = GetDlgItem(dialog, CHECK as i32);
        if button.is_null() {
            return;
        }
        let text = match status {
            Status::Disabled => {
                SetDlgItemTextW(dialog, CHECK_TITLE, w!("Автообновление выключено"));
                w!("")
            }
            Status::Scheduled => w!("Проверка раз в сутки"),
            Status::Checking => w!("Проверяем GitHub…"),
            Status::Current => w!("Новых версий нет"),
            Status::Installing => w!("Запущен установщик"),
            Status::Failed => w!("Проверка не удалась"),
        };
        SetDlgItemTextW(dialog, CHECK_STATUS, text);
        EnableWindow(button, status.can_check() as i32);
    }
}

fn shortcut() -> Shortcut {
    CHOICE.get()
}

pub fn settings(dialog: HWND) -> hotkey::Settings {
    hotkey::Settings {
        shortcut: shortcut(),
        sound: unsafe { IsDlgButtonChecked(dialog, SOUND) == BST_CHECKED },
    }
}

pub fn feedback(dialog: HWND, text: PCWSTR) {
    unsafe {
        SetDlgItemTextW(dialog, HELP, text);
    }
}

fn set_field(dialog: HWND, text: &str) {
    let label: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        SetDlgItemTextW(dialog, FIELD, label.as_ptr());
    }
}

fn set_choice(dialog: HWND, choice: Shortcut) {
    CHOICE.set(choice);
    set_field(dialog, &choice.label());
    let changed = settings(dialog) != hotkey::settings();
    unsafe {
        EnableWindow(GetDlgItem(dialog, APPLY as i32), changed as i32);
        EnableWindow(GetDlgItem(dialog, RESET as i32), (choice != PAUSE) as i32);
    }
    feedback(
        dialog,
        if changed {
            w!("Нажмите «Применить», чтобы сохранить настройки.")
        } else {
            w!("Нажмите в поле своё сочетание или дважды нажмите Shift.")
        },
    );
}

pub fn reset_settings(dialog: HWND) {
    unsafe {
        CheckDlgButton(dialog, SOUND, hotkey::settings().sound as u32);
    }
    set_choice(dialog, hotkey::current());
}

pub fn update(dialog: HWND) {
    unsafe {
        let label: Vec<_> = hotkey::current()
            .label()
            .encode_utf16()
            .chain([0])
            .collect();
        let (resource, status, hint) = if input::paused() {
            (4, w!("На паузе"), w!("Набор текста не отслеживается."))
        } else {
            (1, w!("Работает"), label.as_ptr())
        };
        let icon = LoadIconW(GetModuleHandleW(null()), resource as _);
        SendDlgItemMessageW(dialog, SYMBOL, STM_SETICON, icon as usize, 0);
        SetDlgItemTextW(dialog, STATUS, status);
        SetDlgItemTextW(dialog, HINT, hint);
        SetDlgItemTextW(dialog, TOGGLE as i32, toggle_label());
    }
}

fn style_heading(dialog: HWND) {
    unsafe {
        let base = SendMessageW(dialog, WM_GETFONT, 0, 0);
        let mut font = LOGFONTW::default();
        if GetObjectW(
            base as _,
            size_of::<LOGFONTW>() as i32,
            (&mut font as *mut LOGFONTW).cast(),
        ) == 0
        {
            return;
        }
        font.lfWeight = FW_SEMIBOLD as i32;
        font.lfHeight = font.lfHeight * 4 / 3;
        let heading = CreateFontIndirectW(&font);
        if !heading.is_null() {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, heading as isize);
            SendDlgItemMessageW(dialog, STATUS, WM_SETFONT, heading as usize, 0);
        }
    }
}

unsafe extern "system" fn dialog_proc(dialog: HWND, msg: u32, wp: WPARAM, _: LPARAM) -> isize {
    unsafe {
        match msg {
            WM_INITDIALOG => {
                style_heading(dialog);
                reset_settings(dialog);
                update(dialog);
            }
            WM_COMMAND if matches!(wp, TOGGLE | EXIT | CHECK | APPLY) => {
                PostMessageW(GetWindow(dialog, GW_OWNER), WM_COMMAND, wp, 0);
            }
            WM_COMMAND if wp == RESET => set_choice(dialog, PAUSE),
            WM_COMMAND if wp == SOUND as usize => set_choice(dialog, shortcut()),
            WM_COMMAND if wp & 0xffff == FIELD as usize => match (wp >> 16) as u32 {
                EN_SETFOCUS => recording::start(dialog),
                EN_KILLFOCUS => {
                    recording::stop();
                    set_field(dialog, &shortcut().label());
                }
                _ => return 0,
            },
            recording::RECORDED => recording::display(dialog),
            WM_CLOSE => {
                recording::stop();
                reset_settings(dialog);
                ShowWindow(dialog, SW_HIDE);
            }
            WM_COMMAND if wp & 0xffff == IDCANCEL as usize => {
                SendMessageW(dialog, WM_CLOSE, 0, 0);
            }
            WM_NCDESTROY => {
                recording::stop();
                let font = GetWindowLongPtrW(dialog, GWLP_USERDATA);
                if font != 0 {
                    DeleteObject(font as _);
                }
                return 0;
            }
            _ => return 0,
        }
        1
    }
}

pub fn create(owner: HWND, status: Status) -> HWND {
    let template = if status == Status::Disabled {
        DIALOG
    } else {
        DIALOG_WITH_UPDATES
    };
    unsafe {
        CreateDialogParamW(
            GetModuleHandleW(null()),
            template as _,
            owner,
            Some(dialog_proc),
            0,
        )
    }
}

fn position(cursor: POINT, work: RECT, width: i32, height: i32) -> (i32, i32) {
    let x = (cursor.x - width / 2)
        .min(work.right - width)
        .max(work.left);
    let above = cursor.y - height - 8;
    let y = if above >= work.top {
        above
    } else {
        cursor.y + 8
    };
    (x, y.min(work.bottom - height).max(work.top))
}

pub fn show(dialog: HWND) {
    unsafe {
        if IsWindowVisible(dialog) == 0 {
            let mut cursor = POINT::default();
            let mut rect = RECT::default();
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorPos(&mut cursor) != 0
                && GetWindowRect(dialog, &mut rect) != 0
                && GetMonitorInfoW(
                    MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST),
                    &mut monitor,
                ) != 0
            {
                let (x, y) = position(
                    cursor,
                    monitor.rcWork,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );
                SetWindowPos(
                    dialog,
                    null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            // Программу часто запускают скрытой. Показываем окно и при
            // первом щелчке независимо от параметров запуска процесса.
            SetWindowPos(
                dialog,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
        SetForegroundWindow(dialog);
        SendMessageW(
            dialog,
            WM_NEXTDLGCTL,
            GetDlgItem(dialog, TOGGLE as i32) as usize,
            1,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(window: HWND) -> String {
        let mut buffer = [0; 128];
        let len = unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
        String::from_utf16(&buffer[..len as usize]).unwrap()
    }

    #[test]
    fn shows_the_build_version_and_same_commands_in_both_states() {
        unsafe {
            // Диалог остаётся скрытым, тест не активирует окна пользователя.
            let owner = CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!owner.is_null());
            let compact = create(owner, Status::Disabled);
            assert!(!compact.is_null());
            assert!(GetDlgItem(compact, CHECK as i32).is_null());
            assert_eq!(shortcut(), PAUSE);
            assert_eq!(title(GetDlgItem(compact, FIELD)), "Pause/Break");
            set_choice(compact, Shortcut::chord(12, 0).unwrap());
            assert_eq!(Some(shortcut()), Shortcut::chord(12, 0));
            SendDlgItemMessageW(compact, RESET as i32, BM_CLICK, 0, 0);
            assert_eq!(shortcut(), PAUSE);
            set_choice(compact, Shortcut::chord(5, 0x25).unwrap());
            assert_eq!(
                title(GetDlgItem(compact, FIELD)),
                "Левый Ctrl + Левый Shift + K"
            );
            SendMessageW(compact, WM_CLOSE, 0, 0);
            assert_eq!(shortcut(), PAUSE);
            let offline = create_menu(Status::Disabled);
            assert_eq!(GetMenuState(offline, CHECK as u32, MF_BYCOMMAND), u32::MAX);
            DestroyMenu(offline);
            DestroyWindow(compact);
            let dialog = create(owner, Status::Scheduled);
            assert!(!dialog.is_null());
            assert_eq!(GetWindow(dialog, GW_OWNER), owner);
            assert_eq!(IsWindowVisible(dialog), 0);
            let version = format!("BreakSwitcher {}", env!("CARGO_PKG_VERSION"));
            assert_eq!(title(dialog), version);
            for (paused, status, action) in [
                (false, "Работает", "Пауза"),
                (true, "На паузе", "Запустить"),
                (false, "Работает", "Пауза"),
            ] {
                input::set_paused(paused);
                update(dialog);
                assert_eq!(title(GetDlgItem(dialog, STATUS)), status);
                assert_eq!(title(GetDlgItem(dialog, TOGGLE as i32)), action);
                assert_eq!(title(GetDlgItem(dialog, EXIT as i32)), "Выход");
                assert_ne!(SendDlgItemMessageW(dialog, SYMBOL, STM_GETICON, 0, 0), 0);
                let popup = create_menu(Status::Scheduled);
                assert!(!popup.is_null());
                for (command, expected) in [
                    (OPEN, version.as_str()),
                    (TOGGLE, action),
                    (CHECK, "Проверить обновления"),
                    (EXIT, "Выход"),
                ] {
                    let mut text = [0; 64];
                    let count = GetMenuStringW(
                        popup,
                        command as u32,
                        text.as_mut_ptr(),
                        text.len() as i32,
                        MF_BYCOMMAND,
                    );
                    assert_eq!(
                        String::from_utf16(&text[..count as usize]).unwrap(),
                        expected
                    );
                }
                DestroyMenu(popup);
            }
            let button = GetDlgItem(dialog, CHECK as i32);
            assert_eq!(title(button), "Проверить");
            for (state, expected, enabled) in [
                (Status::Scheduled, "Проверка раз в сутки", true),
                (Status::Checking, "Проверяем GitHub…", false),
                (Status::Current, "Новых версий нет", true),
                (Status::Failed, "Проверка не удалась", true),
                (Status::Installing, "Запущен установщик", false),
            ] {
                update_check(dialog, state);
                assert_eq!(title(GetDlgItem(dialog, CHECK_STATUS)), expected);
                assert_eq!(
                    GetWindowLongW(button, GWL_STYLE) as u32 & WS_DISABLED == 0,
                    enabled
                );
                let popup = create_menu(state);
                assert_eq!(
                    GetMenuState(popup, CHECK as u32, MF_BYCOMMAND) & MF_GRAYED == 0,
                    enabled
                );
                DestroyMenu(popup);
            }
            update_check(dialog, Status::Current);
            for command in [TOGGLE, EXIT, CHECK, APPLY] {
                SendMessageW(dialog, WM_COMMAND, command, 0);
                let mut msg = MSG::default();
                assert_ne!(
                    PeekMessageW(&mut msg, owner, WM_COMMAND, WM_COMMAND, PM_REMOVE),
                    0
                );
                assert_eq!(msg.wParam, command);
            }
            SendMessageW(dialog, WM_CLOSE, 0, 0);
            assert_ne!(IsWindow(dialog), 0);
            assert_ne!(IsWindow(owner), 0);
            DestroyWindow(owner);
            assert_eq!(IsWindow(dialog), 0);
        }
    }

    #[test]
    fn places_panel_inside_the_work_area_on_either_side_of_the_origin() {
        let work = RECT {
            left: -1920,
            top: 40,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(
            position(POINT { x: -1910, y: 10 }, work, 360, 200),
            (-1920, 40)
        );
        assert_eq!(
            position(POINT { x: -20, y: 1100 }, work, 360, 200),
            (-360, 880)
        );
        assert_eq!(
            position(POINT { x: -500, y: 900 }, work, 360, 200),
            (-680, 692)
        );
    }
}
