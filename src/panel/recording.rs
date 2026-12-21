//! Запись работает только при фокусе в поле настройки.
use super::{FIELD, feedback, set_choice, set_field};
use crate::input::hotkey::{self, Gesture, Shortcut};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub const RECORDED: u32 = WM_APP + 4;

#[derive(Clone, Copy, Default)]
struct Recorder {
    held: u8,
    gesture: Gesture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Pass,
    Ignore,
    Preview(u8),
    Choice(Option<Shortcut>),
}

impl Recorder {
    fn event(&mut self, key: u16, scan: u16, time: u32, up: bool) -> Action {
        let side = hotkey::side(key);
        let gesture = self.gesture.event(key, time, up);
        if side == 0 {
            if (key == VK_TAB
                && self.held & !(hotkey::side(VK_LSHIFT) | hotkey::side(VK_RSHIFT)) == 0)
                || (matches!(key, VK_RETURN | VK_ESCAPE) && self.held == 0)
            {
                return Action::Pass;
            }
            if up {
                return Action::Ignore;
            }
            if key == VK_PAUSE && self.held == 0 {
                return Action::Choice(Some(hotkey::PAUSE));
            }
            if scan == 0 || key == VK_PACKET {
                return Action::Choice(None);
            }
            return Action::Choice(Shortcut::chord(self.held, scan));
        }
        if up {
            self.held &= !side;
            gesture.map_or(Action::Ignore, |value| Action::Choice(Some(value)))
        } else {
            self.held |= side;
            Action::Preview(self.held)
        }
    }
}

thread_local! {
    static HOOK: Cell<HHOOK> = const { Cell::new(null_mut()) };
    static DIALOG: Cell<HWND> = const { Cell::new(null_mut()) };
    static STATE: Cell<Recorder> = Cell::default();
}

// Пока записываем, не отправляем набранную команду другой программе.
// Внутри обработчика не меняем элементы окна и не обращаемся к диску.
unsafe extern "system" fn capture(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let dialog = DIALOG.get();
        if code >= 0
            && !dialog.is_null()
            && GetForegroundWindow() == dialog
            && GetFocus() == GetDlgItem(dialog, FIELD)
        {
            let event = &*(lp as *const KBDLLHOOKSTRUCT);
            let mut state = STATE.take();
            let action = state.event(
                event.vkCode as u16,
                hotkey::scan_code(event),
                event.time,
                event.flags & LLKHF_UP != 0,
            );
            STATE.set(state);
            if action != Action::Pass {
                if action != Action::Ignore {
                    PENDING.set(Some(action));
                    PostMessageW(dialog, RECORDED, 0, 0);
                }
                return 1;
            }
        }
        CallNextHookEx(null_mut(), code, wp, lp)
    }
}

thread_local! {
    static PENDING: Cell<Option<Action>> = const { Cell::new(None) };
}

pub fn start(dialog: HWND) {
    stop();
    if unsafe { IsWindowVisible(dialog) } == 0 {
        return;
    }
    let hook =
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(capture), GetModuleHandleW(null()), 0) };
    if hook.is_null() {
        feedback(
            dialog,
            w!("Не удалось включить запись. Выберите поле ещё раз."),
        );
        return;
    }
    DIALOG.set(dialog);
    HOOK.set(hook);
    feedback(
        dialog,
        w!("Нажмите и отпустите сочетание или дважды нажмите Shift. Сторона клавиши важна."),
    );
}

pub fn stop() {
    let hook = HOOK.replace(null_mut());
    if !hook.is_null() {
        unsafe {
            UnhookWindowsHookEx(hook);
        }
    }
    DIALOG.set(null_mut());
    STATE.set(Recorder::default());
    PENDING.set(None);
}

pub fn display(dialog: HWND) {
    match PENDING.take() {
        Some(Action::Preview(flags)) => {
            set_field(dialog, &format!("{} + …", hotkey::modifier_names(flags)));
            feedback(
                dialog,
                w!("Отпустите клавиши для записи или добавьте ещё одну клавишу."),
            );
        }
        Some(Action::Choice(Some(choice))) => set_choice(dialog, choice),
        Some(Action::Choice(None)) => {
            set_choice(dialog, hotkey::current());
            feedback(
                dialog,
                w!("Выберите другое сочетание. Для букв и цифр добавьте Ctrl, Alt или Win."),
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_modifier_pairs_and_double_taps_in_the_same_field() {
        for (first, second) in [
            (VK_LSHIFT, VK_RSHIFT),
            (VK_RSHIFT, VK_LSHIFT),
            (VK_LCONTROL, VK_RSHIFT),
        ] {
            let mut state = Recorder::default();
            state.event(first, 0, 0, false);
            state.event(second, 0, 60, false);
            state.event(second, 0, 90, true);
            assert_eq!(
                state.event(first, 0, 100, true),
                Action::Choice(Shortcut::chord(
                    hotkey::side(first) | hotkey::side(second),
                    0
                ))
            );
        }
        for (key, target) in [
            (VK_LSHIFT, VK_SHIFT),
            (VK_RSHIFT, VK_SHIFT),
            (VK_LCONTROL, VK_CONTROL),
            (VK_RMENU, VK_MENU),
        ] {
            let mut state = Recorder::default();
            assert!(matches!(state.event(key, 0, 0, false), Action::Preview(_)));
            state.event(key, 0, 50, true);
            state.event(key, 0, 120, false);
            assert_eq!(
                state.event(key, 0, 170, true),
                Action::Choice(Some(Shortcut::Double(target)))
            );
        }
    }

    #[test]
    fn records_the_entire_chord_without_overwriting_it_on_release() {
        let mut state = Recorder::default();
        state.event(VK_LCONTROL, 0x1d, 0, false);
        state.event(VK_LSHIFT, 0x2a, 10, false);
        assert_eq!(
            state.event(VK_K, 0x25, 20, false),
            Action::Choice(Shortcut::chord(5, 0x25))
        );
        assert_eq!(state.event(VK_K, 0x25, 30, true), Action::Ignore);
        assert_eq!(state.event(VK_LSHIFT, 0x2a, 40, true), Action::Ignore);
        assert_eq!(state.event(VK_LCONTROL, 0x1d, 50, true), Action::Ignore);
        assert_eq!(
            state.event(VK_PAUSE, 0x45, 80, false),
            Action::Choice(Some(hotkey::PAUSE))
        );
    }

    #[test]
    fn preserves_navigation_and_does_not_count_typing_as_a_double_tap() {
        let mut state = Recorder::default();
        for key in [VK_TAB, VK_RETURN, VK_ESCAPE] {
            assert_eq!(state.event(key, 0, 0, false), Action::Pass);
        }
        state.event(VK_LSHIFT, 0x2a, 0, false);
        assert_eq!(state.event(VK_A, 0x1e, 10, false), Action::Choice(None));
        state.event(VK_A, 0x1e, 20, true);
        state.event(VK_LSHIFT, 0x2a, 30, true);
        state.event(VK_LSHIFT, 0x2a, 80, false);
        assert_eq!(state.event(VK_LSHIFT, 0x2a, 120, true), Action::Ignore);
    }
}
