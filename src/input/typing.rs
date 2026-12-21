//! Одно слово для редакторов с системным курсором без текстовых диапазонов.
use super::{Access, Focus, access, automation, events, keyboard, language};
use crate::convert::{self, LIMIT};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant},
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const CARET_SETTLE_DELAY: Duration = Duration::from_millis(80);
pub(super) const OWN_INPUT: usize = 0x42525357;
pub const REFRESH: u32 = WM_APP + 2;
static REVISION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Caret(i32, i32);

fn active_caret() -> Option<(Focus, Caret)> {
    let (focus, info) = Focus::snapshot()?;
    (info.hwndCaret == info.hwndFocus
        && info.hwndCapture.is_null()
        && info.hwndMenuOwner.is_null()
        && info.hwndMoveSize.is_null())
    .then_some((focus, Caret(info.rcCaret.left, info.rcCaret.top)))
}

#[derive(Default)]
struct Word {
    text: String,
    // Не исправляем хвост слова, если его начало не поместилось.
    overflow: bool,
}

impl Word {
    fn push(&mut self, ch: char) {
        if ch != ' ' && self.text.ends_with(' ') {
            *self = Self::default();
        }
        if self.overflow {
            if ch == ' ' {
                *self = Self::default();
            }
        } else if self.text.chars().count() >= LIMIT {
            self.text.clear();
            self.overflow = ch != ' ';
        } else if ch != ' ' || !self.text.is_empty() {
            self.text.push(ch);
        }
    }
}

struct Typing {
    focus: Focus,
    start: Caret,
    end: Option<Caret>,
    last_input: Instant,
    word: Word,
}

impl Typing {
    fn before_input(previous: Option<Self>, focus: Focus, position: Caret) -> Self {
        let (start, word) = match previous {
            Some(t) if t.matches(focus, position) => (t.start, t.word),
            _ => (position, Word::default()),
        };
        Self {
            focus,
            start,
            end: None,
            last_input: Instant::now(),
            word,
        }
    }

    fn matches(&self, focus: Focus, position: Caret) -> bool {
        self.focus == focus && self.end.is_none_or(|end| end == position)
    }

    fn covers_word(&self, focus: Focus, end: Caret) -> bool {
        // В пределах одной строки даже узкая буква должна сдвинуть курсор.
        self.matches(focus, end)
            && end.1 == self.start.1
            && end.0 - self.start.0 >= self.word.text.chars().count() as i32
    }

    fn observe(&mut self, focus: Focus, position: Caret, now: Instant) -> bool {
        if !self.matches(focus, position) {
            return false;
        }
        // Время нужно только для отрисовки буквы. После этого отслеживаем
        // сдвиги курсора независимо от длительности перерыва в наборе.
        if self.end.is_none() && now.duration_since(self.last_input) >= CARET_SETTLE_DELAY {
            self.end = Some(position);
        }
        true
    }
}

type Pending = Arc<Mutex<Option<Typing>>>;

pub(super) struct Hooks {
    keyboard: HHOOK,
    mouse: HHOOK,
}

impl Hooks {
    pub(super) fn attach(key: HOOKPROC, mouse: HOOKPROC) -> Option<Self> {
        unsafe {
            let module = GetModuleHandleW(null());
            let hooks = Self {
                keyboard: SetWindowsHookExW(WH_KEYBOARD_LL, key, module, 0),
                mouse: SetWindowsHookExW(WH_MOUSE_LL, mouse, module, 0),
            };
            (!hooks.keyboard.is_null() && !hooks.mouse.is_null()).then_some(hooks)
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.keyboard);
            UnhookWindowsHookEx(self.mouse);
        }
    }
}

struct Session {
    field: usize,
    window: usize,
    initial: Caret,
    allowed: Arc<AtomicBool>,
    hooks: Option<Hooks>,
    typing: Pending,
}

impl Session {
    fn matches(&self, focus: Focus) -> bool {
        self.field == focus.field && self.window == focus.window
    }
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    pub(super) static TRAY: Cell<HWND> = const { Cell::new(null_mut()) };
    static DIRTY: Cell<bool> = const { Cell::new(false) };
}

// События фокуса могут относиться к разным полям внутри одного HWND.
// Сразу запрещаем ввод, проверку провайдера выполняем вне обработчика.
fn invalidate() {
    REVISION.fetch_add(1, Ordering::Relaxed);
    if !DIRTY.replace(true) {
        unsafe {
            PostMessageW(TRAY.get(), REFRESH, 0, 0);
        }
    }
}

unsafe extern "system" fn focus_changed(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    match event {
        EVENT_OBJECT_CREATE if object == OBJID_CARET => unsafe {
            PostMessageW(TRAY.get(), REFRESH, 0, 0);
        },
        EVENT_OBJECT_STATECHANGE if object == OBJID_CLIENT => {
            if Focus::current().is_some_and(|focus| focus.field == window as usize) {
                invalidate();
            }
        }
        EVENT_OBJECT_FOCUS | EVENT_SYSTEM_FOREGROUND => {
            super::hotkey::cancel();
            invalidate();
        }
        _ => {}
    }
}

struct Probe {
    focus: Focus,
    allowed: Arc<AtomicBool>,
}

fn check_fields(tray: usize, jobs: mpsc::Receiver<Probe>) {
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return;
        }
        if let Some(client) = automation() {
            for job in jobs {
                if Arc::strong_count(&job.allowed) == 1 || Focus::current() != Some(job.focus) {
                    continue;
                }
                let Ok(element) = client.GetFocusedElement() else {
                    continue;
                };
                if access(&element, job.focus) == Some(Access::Caret)
                    && Focus::current() == Some(job.focus)
                {
                    // Разрешение связано с одной проверкой. Старый ответ
                    // не может включить обработку для нового поля.
                    job.allowed.store(true, Ordering::Release);
                    PostMessageW(tray as _, REFRESH, 0, 0);
                }
            }
        }
        CoUninitialize();
    }
}

pub struct Watch {
    events: [HWINEVENTHOOK; 4],
    jobs: SyncSender<Probe>,
}

impl Watch {
    pub fn start(hwnd: HWND) -> Self {
        TRAY.set(hwnd);
        let (jobs, rx) = mpsc::sync_channel(1);
        let tray = hwnd as usize;
        let _ = std::thread::Builder::new().spawn(move || check_fields(tray, rx));
        let events = [
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_FOCUS,
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_STATECHANGE,
        ]
        .map(|event| unsafe {
            SetWinEventHook(
                event,
                event,
                null_mut(),
                Some(focus_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        });
        let mut watch = Self { events, jobs };
        watch.refresh();
        watch
    }

    pub fn refresh(&mut self) {
        if self.events.iter().any(|h| h.is_null()) {
            return;
        }
        let current = active_caret();
        SESSION.with_borrow_mut(|slot| {
            if DIRTY.replace(false)
                || slot
                    .as_ref()
                    .is_some_and(|s| !current.is_some_and(|(f, _)| s.matches(f)))
            {
                REVISION.fetch_add(1, Ordering::Relaxed);
                *slot = None;
            }
            let Some((focus, position)) = current else {
                return;
            };
            if let Some(s) = slot {
                if s.hooks.is_none() && s.allowed.load(Ordering::Acquire) {
                    s.hooks = Hooks::attach(Some(key_event), Some(mouse_event));
                    if position != s.initial
                        && let Ok(mut typing) = s.typing.lock()
                    {
                        // Начало слова пропущено во время проверки поля.
                        *typing = Some(Typing {
                            focus,
                            start: position,
                            end: None,
                            last_input: Instant::now(),
                            word: Word {
                                overflow: true,
                                ..Word::default()
                            },
                        });
                    }
                }
                if let Ok(mut typing) = s.typing.lock()
                    && typing
                        .as_mut()
                        .is_some_and(|t| !t.observe(focus, position, Instant::now()))
                {
                    *typing = None;
                    REVISION.fetch_add(1, Ordering::Relaxed);
                }
                return;
            }
            let allowed = Arc::new(AtomicBool::new(false));
            if self
                .jobs
                .try_send(Probe {
                    focus,
                    allowed: allowed.clone(),
                })
                .is_ok()
            {
                *slot = Some(Session {
                    window: focus.window,
                    field: focus.field,
                    initial: position,
                    allowed,
                    hooks: None,
                    typing: Pending::default(),
                });
            }
        });
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        REVISION.fetch_add(1, Ordering::Relaxed);
        for hook in self.events {
            unsafe {
                UnhookWinEvent(hook);
            }
        }
        SESSION.set(None);
        DIRTY.set(false);
        TRAY.set(null_mut());
    }
}

unsafe extern "system" fn mouse_event(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp as u32 != WM_MOUSEMOVE {
        invalidate();
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

unsafe extern "system" fn key_event(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let key = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
        if key.dwExtraInfo == OWN_INPUT || super::hotkey::current().preserves_word(key) {
            return unsafe { CallNextHookEx(null_mut(), code, wp, lp) };
        }
        if key.vkCode as u16 == VK_TAB {
            invalidate();
        } else if !DIRTY.get() {
            REVISION.fetch_add(1, Ordering::Relaxed);
            SESSION.with_borrow(|s| {
                if let Some(s) = s
                    && s.hooks.is_some()
                    && let Ok(mut typing) = s.typing.lock()
                {
                    *typing = record(s, typing.take(), key);
                }
            });
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

fn record(session: &Session, previous: Option<Typing>, key: &KBDLLHOOKSTRUCT) -> Option<Typing> {
    let (focus, start) = active_caret()?;
    if !session.matches(focus)
        || key.flags & LLKHF_INJECTED != 0
        || [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            .any(|&k| unsafe { GetAsyncKeyState(k as i32) < 0 })
    {
        return None;
    }
    language(focus.keyboard)?;
    let mut typing = Typing::before_input(previous, focus, start);
    if key.vkCode as u16 == VK_BACK {
        if !typing.word.overflow {
            typing.word.text.pop()?;
        }
    } else {
        let mut state = [0u8; 256];
        let mut units = [0u16; 4];
        unsafe {
            if GetAsyncKeyState(VK_SHIFT as i32) < 0 {
                state[VK_SHIFT as usize] = 0x80;
            }
            state[VK_CAPITAL as usize] = (GetKeyState(VK_CAPITAL as i32) & 1) as u8;
            // Флаг 4 сохраняет внутреннее состояние клавиатуры Windows.
            if ToUnicodeEx(
                key.vkCode,
                key.scanCode,
                state.as_ptr(),
                units.as_mut_ptr(),
                units.len() as i32,
                4,
                focus.keyboard as _,
            ) != 1
            {
                return None;
            }
        }
        let ch = char::from_u32(units[0] as u32)?;
        if ch.is_control() {
            return None;
        }
        if typing.word.text.ends_with(' ') && ch != ' ' {
            typing.start = start;
        }
        typing.word.push(ch);
    }
    (!typing.word.text.is_empty() || typing.word.overflow).then_some(typing)
}

pub(super) struct Recent {
    revision: u64,
    position: Caret,
    typing: Typing,
    pending: Pending,
}

pub(super) fn recent(focus: Focus) -> Option<Recent> {
    SESSION.with_borrow(|session| {
        let s = session.as_ref()?;
        if DIRTY.get() || !s.matches(focus) || s.hooks.is_none() {
            return None;
        }
        let (current, position) = active_caret()?;
        if current != focus {
            return None;
        }
        Some(Recent {
            revision: REVISION.load(Ordering::Relaxed),
            position,
            typing: s
                .typing
                .lock()
                .ok()?
                .take()
                .filter(|t| t.matches(focus, position))?,
            pending: s.typing.clone(),
        })
    })
}

fn selection_keys(count: usize) -> Vec<INPUT> {
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                dwExtraInfo: OWN_INPUT,
                ..Default::default()
            },
        },
    };
    let mut input = vec![key(VK_SHIFT, 0)];
    for _ in 0..count {
        input.push(key(VK_LEFT, KEYEVENTF_EXTENDEDKEY));
        input.push(key(VK_LEFT, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP));
    }
    input.push(key(VK_SHIFT, KEYEVENTF_KEYUP));
    input
}

fn send(input: &[INPUT]) -> bool {
    unsafe {
        SendInput(
            input.len() as u32,
            input.as_ptr(),
            size_of::<INPUT>() as i32,
        ) as usize
            == input.len()
    }
}

impl Recent {
    pub(super) fn apply(self, focus: Focus, same_field: impl Fn() -> bool) -> Option<usize> {
        let unchanged = || self.revision == REVISION.load(Ordering::Relaxed) && focus.unchanged();
        let mut typing = self.typing;
        if !typing.covers_word(focus, self.position) {
            return None;
        }
        let change = convert::change(&typing.word.text, false)?;
        let target = keyboard(focus.keyboard, change.target)?;
        let selection = selection_keys(change.original.chars().count());
        let input = events(&change.replacement);

        if !unchanged() || active_caret()? != (focus, self.position) || !send(&selection) {
            return None;
        }
        // Редактор мог пропустить букву, автоматически изменить текст или
        // проигнорировать Shift+Left. Не пишем поверх непроверенного диапазона.
        let started = Instant::now();
        while active_caret()? != (focus, typing.start) {
            if !unchanged() || started.elapsed() >= Duration::from_millis(250) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        if !same_field()
            || !unchanged()
            || active_caret()? != (focus, typing.start)
            || !send(&input)
        {
            return None;
        }
        focus.switch(target);
        // Пока обрабатывался SendInput, пользователь мог начать новое слово.
        if let Ok(mut pending) = self.pending.lock()
            && self.revision == REVISION.load(Ordering::Relaxed)
        {
            typing.focus.keyboard = target;
            typing.word.text = change.replacement;
            typing.end = None;
            typing.last_input = Instant::now();
            *pending = Some(typing);
        }
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Layout;

    fn typed(value: &str) -> Word {
        let mut word = Word::default();
        for ch in value.chars() {
            word.push(ch);
        }
        word
    }

    #[test]
    fn keeps_only_the_latest_word_with_trailing_spaces() {
        let word = typed("первое  второе Ghbdtn  ");
        assert_eq!(word.text, "Ghbdtn  ");
        let change = convert::change(&word.text, false).unwrap();
        assert_eq!(change.replacement, "Привет  ");
        assert_eq!(change.target, Layout::Russian);
        let reverse = convert::change(&change.replacement, false).unwrap();
        assert_eq!(reverse.replacement, word.text);
        assert!(typed("     ").text.is_empty());
    }

    #[test]
    fn skips_the_entire_overlong_word_until_a_boundary() {
        let mut word = typed(&"a".repeat(LIMIT + 20));
        assert!(word.text.is_empty() && word.overflow);
        for ch in "ghbdtn rfr".chars() {
            word.push(ch);
        }
        assert_eq!(word.text, "rfr");
        assert!(!word.overflow);
    }

    #[test]
    fn keeps_the_word_during_idle_time_until_the_caret_moves() {
        let focus = Focus {
            generation: 0,
            window: 15,
            field: 22,
            keyboard: 0x04090409,
        };
        let mut typing = Typing {
            focus,
            start: Caret(0, 10),
            end: None,
            last_input: Instant::now(),
            word: typed("ghbdtn "),
        };
        let position = Caret(56, 10);
        assert!(typing.observe(focus, position, typing.last_input + CARET_SETTLE_DELAY));
        // Имитируем долгую паузу в наборе без ожидания в самом тесте.
        let later = typing.last_input + Duration::from_secs(3600);
        assert!(typing.observe(focus, position, later));
        assert!(typing.covers_word(focus, position));
        let change = convert::change(&typing.word.text, false).unwrap();
        assert_eq!(change.replacement, "привет ");
        assert!(!typing.observe(focus, Caret(48, 10), later));
    }

    #[test]
    fn continues_the_same_word_after_a_break_between_letters() {
        let focus = Focus {
            generation: 0,
            window: 15,
            field: 22,
            keyboard: 0x04090409,
        };
        let mut first = Typing::before_input(None, focus, Caret(0, 10));
        first.word = typed("ghb");
        let middle = Caret(24, 10);
        let later = first.last_input + Duration::from_secs(60);
        assert!(first.observe(focus, middle, later));
        let mut continued = Typing::before_input(Some(first), focus, middle);
        for ch in "dtn".chars() {
            continued.word.push(ch);
        }
        assert_eq!(continued.word.text, "ghbdtn");
        assert!(continued.start == Caret(0, 10));
        assert!(continued.observe(focus, Caret(48, 10), later + Duration::from_secs(1)));
        let moved = Typing::before_input(Some(continued), focus, middle);
        assert!(moved.word.text.is_empty());
        assert!(moved.start == middle);
    }

    #[test]
    fn rejects_focus_layout_changes_and_unexpected_caret_positions() {
        let focus = Focus {
            generation: 0,
            window: 10,
            field: 10,
            keyboard: 0xf0c00409,
        };
        let typing = Typing {
            focus,
            start: Caret(40, 10),
            end: None,
            last_input: Instant::now(),
            word: typed("ghbdtn"),
        };
        let position = Caret(90, 10);
        assert!(typing.covers_word(focus, position));
        for changed in [
            Focus {
                generation: 2,
                ..focus
            },
            Focus {
                window: 11,
                ..focus
            },
            Focus { field: 12, ..focus },
            Focus {
                keyboard: 0xf0c10419,
                ..focus
            },
        ] {
            assert!(!typing.covers_word(changed, position));
        }
        for end in [Caret(40, 10), Caret(10, 10), Caret(43, 10), Caret(90, 40)] {
            assert!(!typing.covers_word(focus, end));
        }
    }

    #[test]
    fn cancels_when_the_editor_moves_the_caret_after_rendering() {
        let focus = Focus {
            generation: 0,
            window: 15,
            field: 22,
            keyboard: 0x04090409,
        };
        let mut typing = Typing {
            focus,
            start: Caret(0, 10),
            end: None,
            last_input: Instant::now(),
            word: typed("ghbdtn"),
        };
        let ready = typing.last_input + CARET_SETTLE_DELAY;
        assert!(typing.observe(focus, Caret(0, 10), typing.last_input));
        assert!(typing.end.is_none());
        assert!(typing.observe(focus, Caret(48, 10), ready));
        assert!(typing.covers_word(focus, Caret(48, 10)));
        assert!(!typing.covers_word(focus, Caret(40, 10)));
        assert!(!typing.observe(focus, Caret(40, 10), ready));
        assert!(!typing.observe(Focus { field: 23, ..focus }, Caret(48, 10), ready));
    }

    #[test]
    fn selects_one_character_per_letter_then_releases_shift_before_text() {
        let input = selection_keys(3);
        let keys = input
            .iter()
            .map(|event| unsafe { event.Anonymous.ki })
            .collect::<Vec<_>>();
        assert!(keys.iter().all(|key| key.dwExtraInfo == OWN_INPUT));
        assert_eq!(keys.len(), 8);
        assert_eq!((keys[0].wVk, keys[0].dwFlags), (VK_SHIFT, 0));
        for pair in keys[1..7].chunks_exact(2) {
            assert_eq!(
                (pair[0].wVk, pair[0].dwFlags),
                (VK_LEFT, KEYEVENTF_EXTENDEDKEY)
            );
            assert_eq!(
                (pair[1].wVk, pair[1].dwFlags),
                (VK_LEFT, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP)
            );
        }
        assert_eq!((keys[7].wVk, keys[7].dwFlags), (VK_SHIFT, KEYEVENTF_KEYUP));
    }
}
