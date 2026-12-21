//! Одна активная команда. Горячая клавиша определяется по физическим клавишам.
use super::{
    Focus, on_hotkey,
    typing::{Hooks, TRAY},
};
use std::{
    cell::Cell,
    fs,
    io::{self, Write},
    path::Path,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

const FILE: &str = "BreakSwitcher.ini";
const RELEASE_TIMER: usize = 2;
const TAP_MS: u32 = 300;
const GAP_MS: u32 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Pause,
    Double(u16),
    // Нулевой скан-код означает сочетание из одних модификаторов.
    Chord { sides: u8, scan: u16 },
}

pub const PAUSE: Shortcut = Shortcut::Pause;
const MODIFIERS: [(u16, u32, &str); 8] = [
    (VK_LCONTROL, MOD_CONTROL, "Левый Ctrl"),
    (VK_RCONTROL, MOD_CONTROL, "Правый Ctrl"),
    (VK_LSHIFT, MOD_SHIFT, "Левый Shift"),
    (VK_RSHIFT, MOD_SHIFT, "Правый Shift"),
    (VK_LMENU, MOD_ALT, "Левый Alt"),
    (VK_RMENU, MOD_ALT, "Правый Alt"),
    (VK_LWIN, MOD_WIN, "Левый Win"),
    (VK_RWIN, MOD_WIN, "Правый Win"),
];

pub fn side(key: u16) -> u8 {
    MODIFIERS
        .iter()
        .position(|&(vk, _, _)| key == vk)
        .map_or(0, |i| 1 << i)
}

fn mask(sides: u8) -> u32 {
    MODIFIERS
        .iter()
        .enumerate()
        .filter(|(i, _)| sides & (1 << i) != 0)
        .fold(0, |flags, (_, &(_, flag, _))| flags | flag)
}

pub fn modifier_names(sides: u8) -> String {
    MODIFIERS
        .iter()
        .enumerate()
        .filter(|(i, _)| sides & (1 << i) != 0)
        .map(|(_, &(_, _, name))| name)
        .collect::<Vec<_>>()
        .join(" + ")
}

pub fn scan_code(event: &KBDLLHOOKSTRUCT) -> u16 {
    let scan = (event.scanCode & 0xff) as u16;
    if scan == 0 {
        return unsafe { MapVirtualKeyW(event.vkCode, MAPVK_VK_TO_VSC_EX) as u16 };
    }
    if event.flags & LLKHF_EXTENDED != 0 {
        scan | 0xe000
    } else {
        scan
    }
}

fn virtual_key(scan: u16) -> u16 {
    unsafe { MapVirtualKeyW(scan as u32, MAPVK_VSC_TO_VK_EX) as u16 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub shortcut: Shortcut,
    pub sound: bool,
}

const DEFAULTS: Settings = Settings {
    shortcut: PAUSE,
    sound: false,
};

impl Settings {
    pub fn load(dir: &Path) -> Self {
        let Ok(text) = fs::read_to_string(dir.join(FILE)) else {
            return DEFAULTS;
        };
        let mut settings = DEFAULTS;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("shortcut=") {
                settings.shortcut = Shortcut::parse(value);
            }
            if let Some(value) = line.strip_prefix("sound=") {
                settings.sound = value == "true";
            }
        }
        settings
    }

    pub fn save(self, dir: &Path) -> io::Result<()> {
        let text = format!(
            "shortcut={}\nsound={}\n",
            self.shortcut.encode(),
            self.sound
        );
        let temp = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&temp)?;
        let result = file.write_all(text.as_bytes());
        drop(file);
        result
            .and_then(|_| fs::rename(&temp, dir.join(FILE)))
            .inspect_err(|_| {
                let _ = fs::remove_file(temp);
            })
    }
}

impl Shortcut {
    pub fn chord(sides: u8, scan: u16) -> Option<Self> {
        if scan == 0 {
            return (sides.count_ones() >= 2).then_some(Self::Chord { sides, scan });
        }
        let key = virtual_key(scan);
        let modifiers = mask(sides);
        if !matches!(scan >> 8, 0 | 0xe0)
            || key == 0
            || side(key) != 0
            || matches!(key, VK_F12 | VK_PACKET | VK_PROCESSKEY)
            || (key == VK_DELETE && modifiers == (MOD_CONTROL | MOD_ALT))
            || (key == VK_L && modifiers == MOD_WIN)
        {
            return None;
        }
        // Оставляем обычный набор, в том числе заглавных букв, редактору.
        let single = matches!(key, VK_INSERT | VK_CAPITAL | VK_SCROLL | VK_F1..=VK_F24);
        let printable = matches!(key, VK_0..=VK_9 | VK_A..=VK_Z | VK_NUMPAD0..=VK_DIVIDE
            | VK_OEM_1..=VK_OEM_3 | VK_OEM_4..=VK_OEM_8 | VK_OEM_102);
        if (sides == 0 && !single) || (modifiers == MOD_SHIFT && printable) {
            return None;
        }
        Some(Self::Chord { sides, scan })
    }

    pub fn label(self) -> String {
        let (sides, scan) = match self {
            Self::Pause => return "Pause/Break".into(),
            Self::Double(VK_CONTROL) => return "Дважды Ctrl".into(),
            Self::Double(VK_MENU) => return "Дважды Alt".into(),
            Self::Double(_) => return "Дважды Shift".into(),
            Self::Chord { sides, scan } => (sides, scan),
        };
        let modifiers = modifier_names(sides);
        if scan == 0 {
            return modifiers;
        }
        let key = virtual_key(scan);
        let name = match key {
            VK_A..=VK_Z | VK_0..=VK_9 => (key as u8 as char).to_string(),
            VK_F1..=VK_F24 => format!("F{}", key - VK_F1 + 1),
            _ => key_name(scan),
        };
        if modifiers.is_empty() {
            name
        } else {
            format!("{modifiers} + {name}")
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "DoubleShift" => Self::Double(VK_SHIFT),
            "DoubleCtrl" => Self::Double(VK_CONTROL),
            "DoubleAlt" => Self::Double(VK_MENU),
            _ => value
                .split_once(':')
                .and_then(|(sides, scan)| Self::chord(sides.parse().ok()?, scan.parse().ok()?))
                .unwrap_or(PAUSE),
        }
    }

    fn encode(self) -> String {
        match self {
            Self::Pause => "Pause".into(),
            Self::Double(VK_CONTROL) => "DoubleCtrl".into(),
            Self::Double(VK_MENU) => "DoubleAlt".into(),
            Self::Double(_) => "DoubleShift".into(),
            Self::Chord { sides, scan } => format!("{sides}:{scan}"),
        }
    }

    pub(super) fn preserves_word(self, event: &KBDLLHOOKSTRUCT) -> bool {
        let key = event.vkCode as u16;
        if matches!(key, VK_SHIFT | VK_LSHIFT | VK_RSHIFT) {
            return true;
        }
        match self {
            Self::Pause => key == VK_PAUSE,
            Self::Double(target) => matches!(
                (target, key),
                (VK_MENU, VK_LMENU | VK_RMENU) | (VK_CONTROL, VK_LCONTROL | VK_RCONTROL)
            ),
            Self::Chord { sides, scan } => {
                sides & side(key) != 0
                    || (scan != 0 && scan == scan_code(event) && pressed_sides() == sides)
            }
        }
    }
}

fn key_name(scan: u16) -> String {
    let mut buffer = [0; 64];
    let extended = u32::from(scan >> 8 == 0xe0);
    let count = unsafe {
        GetKeyNameTextW(
            (((scan as u32 & 0xff) << 16) | (extended << 24)) as i32,
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        )
    };
    if count > 0 {
        String::from_utf16_lossy(&buffer[..count as usize])
    } else {
        format!("Scan {scan}")
    }
}

fn pressed_sides() -> u8 {
    MODIFIERS
        .iter()
        .enumerate()
        .filter(|(_, (key, _, _))| down(*key))
        .fold(0, |bits, (i, _)| bits | (1 << i))
}

fn down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}

thread_local! {
    static CURRENT: Cell<Settings> = const { Cell::new(DEFAULTS) };
    static GESTURE: Cell<Option<(Focus, Gesture)>> = const { Cell::new(None) };
    static PENDING: Cell<Option<(Focus, Instant)>> = const { Cell::new(None) };
}

pub fn current() -> Shortcut {
    settings().shortcut
}

pub fn settings() -> Settings {
    CURRENT.get()
}

pub fn select(settings: Settings) {
    CURRENT.set(settings);
}

pub(super) fn cancel() {
    GESTURE.set(None);
    PENDING.set(None);
}

// Один распознаватель для записи и исполнения. Сочетание модификаторов
// завершаем только после отпускания всех клавиш. Ctrl+Shift+K не должно
// превращаться в Ctrl+Shift, даже если K нажали с небольшой задержкой.
#[derive(Clone, Copy, Default)]
pub struct Gesture {
    held: u8,
    chord: u8,
    start: u32,
    tap: Option<(u16, u32)>,
}

impl Gesture {
    pub fn event(&mut self, key: u16, time: u32, up: bool) -> Option<Shortcut> {
        let bit = side(key);
        if bit == 0 {
            *self = Self::default();
            return None;
        }
        if !up {
            if self.held == 0 {
                self.start = time;
                self.chord = 0;
            }
            self.held |= bit;
            self.chord |= bit;
            return None;
        }
        if self.held & bit == 0 {
            *self = Self::default();
            return None;
        }
        self.held &= !bit;
        if self.held != 0 {
            return None;
        }
        let first = self.tap.take();
        if self.chord.count_ones() > 1 {
            return Shortcut::chord(self.chord, 0);
        }
        if time.wrapping_sub(self.start) > TAP_MS {
            return None;
        }
        if first.is_some_and(|(previous, end)| {
            previous == key && self.start.wrapping_sub(end) <= GAP_MS
        }) {
            return match key {
                VK_LSHIFT | VK_RSHIFT => Some(Shortcut::Double(VK_SHIFT)),
                VK_LCONTROL | VK_RCONTROL => Some(Shortcut::Double(VK_CONTROL)),
                VK_LMENU | VK_RMENU => Some(Shortcut::Double(VK_MENU)),
                _ => None,
            };
        }
        self.tap = Some((key, time));
        None
    }
}

fn tap_event(focus: Focus, key: u16, time: u32, up: bool) -> bool {
    let mut gesture = GESTURE
        .take()
        .filter(|(previous, _)| *previous == focus)
        .map(|(_, gesture)| gesture)
        .unwrap_or_default();
    let action = gesture.event(key, time, up);
    GESTURE.set(Some((focus, gesture)));
    action == Some(current())
}

thread_local! {
    static CAPTURED: Cell<Option<u16>> = const { Cell::new(None) };
}

fn handle_key(event: &KBDLLHOOKSTRUCT) -> bool {
    let key = event.vkCode as u16;
    // У VK_PACKET вместо скан-кода передаётся символ UTF-16.
    if key == VK_PACKET || event.dwExtraInfo == super::typing::OWN_INPUT {
        cancel();
        return false;
    }
    let up = event.flags & LLKHF_UP != 0;
    let scan = scan_code(event);
    // Завершаем перехват той же физической клавиши даже после отмены
    // команды. Автоповтор не должен запустить исправление ещё раз.
    if CAPTURED.get() == Some(scan) {
        if up {
            CAPTURED.set(None);
        }
        return true;
    }
    if PENDING.get().is_some() {
        if !up {
            cancel();
        }
        return false;
    }
    if event.flags & LLKHF_LOWER_IL_INJECTED != 0
        || [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
            .into_iter()
            .any(down)
    {
        cancel();
        return false;
    }
    if let Shortcut::Chord {
        sides,
        scan: expected,
    } = current()
        && expected != 0
    {
        if !up
            && scan == expected
            && pressed_sides() == sides
            && let Some(focus) = Focus::current()
            && await_release(TRAY.get(), focus)
        {
            CAPTURED.set(Some(scan));
            return true;
        }
        return false;
    }
    if side(key) == 0 {
        cancel();
    } else if let Some(focus) = Focus::current() {
        if tap_event(focus, key, event.time, up) && pressed_sides() & !side(key) == 0 {
            await_release(TRAY.get(), focus);
        }
    } else {
        cancel();
    }
    false
}

unsafe extern "system" fn key_event(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && handle_key(unsafe { &*(lp as *const KBDLLHOOKSTRUCT) }) {
        return 1;
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

unsafe extern "system" fn mouse_event(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp as u32 != WM_MOUSEMOVE {
        cancel();
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

fn await_release(hwnd: HWND, focus: Focus) -> bool {
    if !hwnd.is_null() && unsafe { SetTimer(hwnd, RELEASE_TIMER, 10, None) } != 0 {
        PENDING.set(Some((focus, Instant::now())));
        return true;
    }
    false
}

const HOTKEY: i32 = 1;

pub struct Binding {
    hwnd: HWND,
    hooks: Option<Hooks>,
}

impl Binding {
    pub fn register(hwnd: HWND, shortcut: Shortcut) -> Result<Self, PCWSTR> {
        // RegisterHotKey не различает стороны. Для сочетаний со скан-кодом
        // только проверяем конфликт, чтобы оставить другую сторону свободной.
        let native = match shortcut {
            Shortcut::Pause => Some((VK_PAUSE, 0)),
            Shortcut::Chord { sides, scan } if scan != 0 => Some((virtual_key(scan), mask(sides))),
            _ => None,
        };
        if let Some((key, modifiers)) = native {
            let id = if shortcut == PAUSE { HOTKEY } else { 2 };
            unsafe {
                if RegisterHotKey(hwnd, id, modifiers | MOD_NOREPEAT, key as u32) == 0 {
                    return Err(w!("Сочетание занято или недоступно. Выберите другое."));
                }
                if shortcut == PAUSE {
                    return Ok(Self { hwnd, hooks: None });
                }
                UnregisterHotKey(hwnd, id);
            }
        }
        let hooks = Hooks::attach(Some(key_event), Some(mouse_event))
            .ok_or(w!("Не удалось включить выбранное сочетание."))?;
        Ok(Self {
            hwnd,
            hooks: Some(hooks),
        })
    }

    pub fn handle(&self, message: &MSG, dialog: HWND) {
        if message.message == WM_HOTKEY && message.wParam == HOTKEY as usize && current() == PAUSE {
            if let Some(focus) = Focus::current()
                && focus.window != dialog as usize
            {
                on_hotkey(focus);
            }
        } else if message.message == WM_TIMER && message.wParam == RELEASE_TIMER {
            let pending = PENDING.get().filter(|(focus, start)| {
                focus.window != dialog as usize
                    && start.elapsed() < Duration::from_secs(1)
                    && Focus::current() == Some(*focus)
            });
            if let Some((focus, _)) = pending
                && (!focus.unchanged() || pressed_sides() != 0 || CAPTURED.get().is_some())
            {
                return;
            }
            unsafe {
                KillTimer(self.hwnd, RELEASE_TIMER);
            }
            PENDING.set(None);
            CAPTURED.set(None);
            if let Some((focus, _)) = pending {
                on_hotkey(focus);
            }
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        cancel();
        CAPTURED.set(None);
        unsafe {
            KillTimer(self.hwnd, RELEASE_TIMER);
            if self.hooks.is_none() {
                UnregisterHotKey(self.hwnd, HOTKEY);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOCUS: Focus = Focus {
        generation: 0,
        window: 1,
        field: 2,
        keyboard: 0x409,
    };

    #[test]
    fn accepts_only_short_pairs_of_the_same_shift() {
        select(Settings {
            shortcut: Shortcut::Double(VK_SHIFT),
            ..DEFAULTS
        });
        for key in [VK_LSHIFT, VK_RSHIFT] {
            cancel();
            for (time, up, expected) in [
                (10, false, false),
                (80, true, false),
                (170, false, false),
                (240, true, true),
                (300, false, false),
                (330, true, false),
            ] {
                assert_eq!(tap_event(FOCUS, key, time, up), expected);
            }
        }
    }

    #[test]
    fn rejects_holds_slow_pairs_layout_and_focus_changes() {
        select(Settings {
            shortcut: Shortcut::Double(VK_SHIFT),
            ..DEFAULTS
        });
        for (second_focus, key, start, end) in [
            (FOCUS, VK_RSHIFT, 200, 270),
            (FOCUS, VK_LSHIFT, 200, 200 + TAP_MS + 1),
            (FOCUS, VK_LSHIFT, 101 + GAP_MS, 150 + GAP_MS),
            (Focus { field: 4, ..FOCUS }, VK_LSHIFT, 200, 270),
            (
                Focus {
                    keyboard: 0x419,
                    ..FOCUS
                },
                VK_LSHIFT,
                200,
                270,
            ),
            (
                Focus {
                    generation: 2,
                    ..FOCUS
                },
                VK_LSHIFT,
                200,
                270,
            ),
        ] {
            cancel();
            assert!(!tap_event(FOCUS, VK_LSHIFT, 50, false));
            assert!(!tap_event(FOCUS, VK_LSHIFT, 100, true));
            assert!(!tap_event(second_focus, key, start, false));
            assert!(!tap_event(second_focus, key, end, true));
        }
    }

    #[test]
    fn cancellation_discards_both_partial_and_pending_gestures() {
        cancel();
        tap_event(FOCUS, VK_LSHIFT, 0, false);
        tap_event(FOCUS, VK_LSHIFT, 40, true);
        assert!(GESTURE.get().is_some());
        PENDING.set(Some((FOCUS, Instant::now())));
        cancel();
        assert!(GESTURE.get().is_none());
        assert!(PENDING.get().is_none());
    }

    #[test]
    fn distinguishes_modifier_sides_and_cancels_longer_shortcuts() {
        let expected = Shortcut::chord(side(VK_LCONTROL) | side(VK_RSHIFT), 0).unwrap();
        select(Settings {
            shortcut: expected,
            ..DEFAULTS
        });
        for (ctrl, shift, matches) in [
            (VK_LCONTROL, VK_LSHIFT, false),
            (VK_RCONTROL, VK_RSHIFT, false),
            (VK_LCONTROL, VK_RSHIFT, true),
        ] {
            cancel();
            assert!(!tap_event(FOCUS, ctrl, 0, false));
            assert!(!tap_event(FOCUS, shift, 20, false));
            assert!(!tap_event(FOCUS, ctrl, 40, true));
            assert_eq!(tap_event(FOCUS, shift, 75, true), matches);
        }
        let mut gesture = Gesture::default();
        for (key, up) in [
            (VK_LCONTROL, false),
            (VK_RSHIFT, false),
            (VK_K, false),
            (VK_K, true),
            (VK_RSHIFT, true),
            (VK_LCONTROL, true),
        ] {
            assert_eq!(gesture.event(key, 50, up), None);
        }
        assert_eq!(expected.label(), "Левый Ctrl + Правый Shift");
    }

    #[test]
    fn compares_scan_codes_independently_of_virtual_keys_and_preserves_extended_keys() {
        let mut event = KBDLLHOOKSTRUCT {
            vkCode: VK_K as u32,
            scanCode: 0x25,
            ..Default::default()
        };
        let shortcut = Shortcut::chord(5, scan_code(&event)).unwrap();
        assert_eq!(shortcut.label(), "Левый Ctrl + Левый Shift + K");
        event.vkCode = VK_A as u32;
        assert_eq!(Shortcut::chord(5, scan_code(&event)), Some(shortcut));
        event.flags = LLKHF_EXTENDED;
        assert_eq!(scan_code(&event), 0xe025);
        assert_eq!(Shortcut::chord(0, 0x25), None);
        assert_eq!(Shortcut::chord(side(VK_LSHIFT), 0x25), None);
        assert_eq!(Shortcut::chord(side(VK_LSHIFT), 0), None);
        assert_eq!(Shortcut::chord(0, 0x42).unwrap().label(), "F8");
    }

    #[test]
    fn saves_one_choice_and_defaults_to_pause_for_an_invalid_file() {
        let dir =
            std::env::temp_dir().join(format!("break-switcher-hotkey-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert_eq!(Settings::load(&dir), DEFAULTS);
        for choice in [
            Shortcut::chord(12, 0).unwrap(),
            Shortcut::Double(VK_SHIFT),
            Shortcut::chord(5, 37).unwrap(),
            PAUSE,
        ] {
            for sound in [true, false] {
                let settings = Settings {
                    shortcut: choice,
                    sound,
                };
                settings.save(&dir).unwrap();
                assert_eq!(Settings::load(&dir), settings);
            }
        }
        fs::write(dir.join(FILE), "shortcut=65\nsound=garbage").unwrap();
        assert_eq!(Settings::load(&dir), DEFAULTS);
        fs::remove_file(dir.join(FILE)).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
