use crate::convert::{self, LIMIT, Layout};
use std::{
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use windows::Win32::{System::Com::*, UI::Accessibility::*};
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

// Дескрипторы нужны только для сравнения с фокусом и запроса смены раскладки.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Focus {
    window: usize,
    field: usize,
    keyboard: usize,
}

impl Focus {
    fn current() -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if window.is_null()
                || GetGUIThreadInfo(0, &mut info) == 0
                || info.hwndFocus.is_null()
                || info.hwndActive != window
            {
                return None;
            }
            let thread = GetWindowThreadProcessId(info.hwndFocus, null_mut());
            let keyboard = GetKeyboardLayout(thread) as usize;
            Some(Self {
                window: window as usize,
                field: info.hwndFocus as usize,
                keyboard,
            })
        }
    }

    fn unchanged(self) -> bool {
        Self::current() == Some(self)
            && [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_LBUTTON]
                .iter()
                .all(|&key| unsafe { GetAsyncKeyState(key as i32) >= 0 })
    }
}

pub fn active_layout() -> Option<Layout> {
    // Для индикатора читаем только язык потока активного окна, без запроса текста.
    let keyboard = Focus::current().map(|f| f.keyboard).or_else(|| unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
        (thread != 0).then(|| GetKeyboardLayout(thread) as usize)
    })?;
    indicator_language(keyboard)
}

fn indicator_language(keyboard: usize) -> Option<Layout> {
    // Основной язык без регионального варианта, в том числе для нестандартных раскладок.
    match keyboard & 0x03ff {
        0x09 => Some(Layout::English),
        0x19 => Some(Layout::Russian),
        _ => None,
    }
}

fn language(layout: usize) -> Option<Layout> {
    match layout & 0xffff {
        0x0409 => Some(Layout::English),
        0x0419 => Some(Layout::Russian),
        _ => None,
    }
}

fn choose_layout(current: usize, target: Layout, layouts: &[usize]) -> Option<usize> {
    if language(current)? == target {
        return Some(current);
    }
    // Если активна нестандартная раскладка, предпочитаем такую же пару (например, Бирмана).
    let standard = |id: usize| (id >> 16) as u16 == id as u16;
    layouts
        .iter()
        .copied()
        .filter(|&id| language(id) == Some(target))
        .min_by_key(|&id| standard(id) != standard(current))
}

fn keyboard(current: usize, target: Layout) -> Option<usize> {
    let mut loaded = [null_mut(); 64];
    let count = unsafe { GetKeyboardLayoutList(loaded.len() as i32, loaded.as_mut_ptr()) };
    let layouts = loaded.map(|id| id as usize);
    choose_layout(
        current,
        target,
        layouts.get(..usize::try_from(count).ok()?)?,
    )
}

fn selection(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
    unsafe {
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        ranges.GetElement(0).ok()
    }
}

fn text(range: &IUIAutomationTextRange) -> Option<String> {
    let content = unsafe { range.GetText((LIMIT + 2) as i32).ok()? };
    String::from_utf16(&content).ok()
}

struct Edit {
    original: IUIAutomationTextRange,
    range: IUIAutomationTextRange,
    pattern: IUIAutomationTextPattern,
    before: String,
    after: String,
    target: Layout,
}

impl Edit {
    fn read(element: &IUIAutomationElement) -> Option<Self> {
        unsafe {
            if element.CurrentIsPassword().ok()?.as_bool()
                || !element.CurrentIsEnabled().ok()?.as_bool()
                || ![UIA_EditControlTypeId, UIA_DocumentControlTypeId]
                    .contains(&element.CurrentControlType().ok()?)
            {
                return None;
            }
            let pattern = element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let original = selection(&pattern)?;
            let read_only = original
                .GetAttributeValue(UIA_IsReadOnlyAttributeId)
                .ok()
                .and_then(|value| bool::try_from(&value).ok());
            if read_only.unwrap_or_else(|| {
                element
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.CurrentIsReadOnly())
                    .map(|v| v.as_bool())
                    .unwrap_or(true)
            }) {
                return None;
            }
            let start = TextPatternRangeEndpoint_Start;
            let selected = original
                .CompareEndpoints(start, &original, TextPatternRangeEndpoint_End)
                .ok()?
                != 0;
            let range = original.Clone().ok()?;
            let context = if selected {
                text(&original)?
            } else {
                let prefix = original.Clone().ok()?;
                let count = (LIMIT + 1) as i32;
                prefix
                    .MoveEndpointByUnit(start, TextUnit_Character, -count)
                    .ok()?;
                let value = text(&prefix)?;
                if value.encode_utf16().count() > count as usize {
                    return None;
                }
                value
            };
            let change = convert::change(&context, selected)?;
            if !selected {
                let count = change.original.chars().count() as i32;
                if range
                    .MoveEndpointByUnit(start, TextUnit_Character, -count)
                    .ok()?
                    != -count
                {
                    return None;
                }
            }
            if text(&range)? != change.original {
                return None;
            }
            Some(Self {
                original,
                range,
                pattern,
                before: change.original.to_owned(),
                after: change.replacement,
                target: change.target,
            })
        }
    }

    fn matches(&self, expected: &IUIAutomationTextRange) -> bool {
        selection(&self.pattern)
            .is_some_and(|live| unsafe { live.Compare(expected).is_ok_and(|b| b.as_bool()) })
            && text(&self.range).as_deref() == Some(&self.before)
    }
}

fn events(value: &str) -> Vec<INPUT> {
    value
        .encode_utf16()
        .flat_map(|unit| {
            [0, KEYEVENTF_KEYUP].map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE | flags,
                        ..Default::default()
                    },
                },
            })
        })
        .collect()
}

fn correct(focus: Focus, started: Instant) -> Option<()> {
    unsafe {
        let client: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        client.SetConnectionTimeout(350).ok()?;
        client.SetTransactionTimeout(350).ok()?;
        if !focus.unchanged() {
            return None;
        }
        let element = client.GetFocusedElement().ok()?;
        let edit = Edit::read(&element)?;
        let target = keyboard(focus.keyboard, edit.target)?;
        let input = events(&edit.after);
        let ready = |confirm_selection: bool| {
            // Провайдер может кэшировать текст на время жизни полученного элемента.
            let Ok(live) = client.GetFocusedElement() else {
                return false;
            };
            client
                .CompareElements(&element, &live)
                .is_ok_and(|v| v.as_bool())
                && live.CurrentIsPassword().is_ok_and(|v| !v.as_bool())
                && (!confirm_selection
                    || live
                        .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                        .ok()
                        .and_then(|p| selection(&p))
                        .and_then(|r| text(&r))
                        .as_deref()
                        == Some(&edit.before))
                && started.elapsed().as_millis() < 1200
                && focus.unchanged()
        };
        if !edit.matches(&edit.original) || !ready(false) {
            return None;
        }
        edit.range.Select().ok()?;
        if !edit.matches(&edit.range) || !ready(true) {
            if focus.unchanged() && edit.matches(&edit.range) {
                let _ = edit.original.Select();
            }
            return None;
        }
        let sent = SendInput(
            input.len() as u32,
            input.as_ptr(),
            size_of::<INPUT>() as i32,
        );
        if sent == 0 && focus.unchanged() {
            let _ = edit.original.Select();
        }
        if sent as usize != input.len() {
            return None;
        }
        if target != focus.keyboard && Focus::current() == Some(focus) {
            PostMessageW(
                focus.field as _,
                WM_INPUTLANGCHANGEREQUEST,
                0,
                target as isize,
            );
        }
        Some(())
    }
}

pub fn on_break() {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let Some(focus) = Focus::current() else {
        return;
    };
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let started = Instant::now();
    // Запросы к провайдеру интерфейса выполняются вне потока трея.
    if std::thread::Builder::new()
        .spawn(move || {
            unsafe {
                if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                    correct(focus, started);
                    CoUninitialize();
                }
            }
            BUSY.store(false, Ordering::Release);
        })
        .is_err()
    {
        BUSY.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_selects_only_the_word_in_a_native_edit() {
        use std::ptr::null;
        use windows_sys::{Win32::UI::Controls::EM_SETSEL, core::w};
        // Скрытые поля принадлежат только тесту. Фокус, клавиатуру и буфер не трогаем.
        let (tx, rx) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || unsafe {
            let fields = [0, ES_PASSWORD, ES_READONLY].map(|style| {
                let field = CreateWindowExW(
                    0,
                    w!("EDIT"),
                    w!("one Ghbdtn"),
                    WS_POPUP | style as u32,
                    0,
                    0,
                    300,
                    30,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!field.is_null());
                SendMessageW(field, EM_SETSEL, 10, 10);
                field as usize
            });
            tx.send((fields, GetWindowThreadProcessId(fields[0] as _, null_mut())))
                .unwrap();
            let mut message = MSG::default();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
            for field in fields {
                DestroyWindow(field as _);
            }
        });
        let (fields, thread) = rx.recv().unwrap();
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            {
                let client: IUIAutomation2 =
                    CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
                let [normal, password, locked] = fields.map(|hwnd| {
                    client
                        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd as _))
                        .unwrap()
                });
                assert!(Edit::read(&password).is_none());
                assert!(Edit::read(&locked).is_none());
                let edit = Edit::read(&normal).expect("Editable text range");
                assert_eq!(edit.before, "Ghbdtn");
                assert_eq!(edit.after, "Привет");
                assert!(edit.matches(&edit.original));
                edit.range.Select().unwrap();
                assert!(edit.matches(&edit.range));
                // Передаём символы непосредственно скрытому полю без глобального SendInput.
                for event in events(&edit.after).iter().step_by(2) {
                    SendMessageW(
                        fields[0] as _,
                        WM_CHAR,
                        event.Anonymous.ki.wScan as usize,
                        1,
                    );
                }
                let refresh = || {
                    client
                        .ElementFromHandle(windows::Win32::Foundation::HWND(fields[0] as _))
                        .unwrap()
                };
                let reverse = Edit::read(&refresh()).unwrap();
                assert_eq!(reverse.before, "Привет");
                assert_eq!(reverse.after, "Ghbdtn");
                reverse.range.Select().unwrap();
                for event in events(&reverse.after).iter().step_by(2) {
                    SendMessageW(
                        fields[0] as _,
                        WM_CHAR,
                        event.Anonymous.ki.wScan as usize,
                        1,
                    );
                }
                let mut content = [0u16; 32];
                let len =
                    GetWindowTextW(fields[0] as _, content.as_mut_ptr(), content.len() as i32);
                assert_eq!(
                    String::from_utf16(&content[..len as usize]).unwrap(),
                    "one Ghbdtn"
                );
                SendMessageW(fields[0] as _, EM_SETSEL, 0, 3);
                assert!(!edit.matches(&edit.range));
                assert_eq!(Edit::read(&normal).unwrap().before, "one");
            }
            CoUninitialize();
            PostThreadMessageW(thread, WM_QUIT, 0, 0);
        }
        owner.join().unwrap();
    }

    #[test]
    fn recognizes_indicator_languages_independently_of_layout_variants() {
        for keyboard in [0x04090409, 0xf0110409, 0x08090809] {
            assert_eq!(indicator_language(keyboard), Some(Layout::English));
        }
        for keyboard in [0x04190419, 0xf0120419] {
            assert_eq!(indicator_language(keyboard), Some(Layout::Russian));
        }
        assert_eq!(indicator_language(0x04070407), None);
        assert_eq!(indicator_language(0), None);
    }

    #[test]
    fn selects_only_loaded_layouts_and_preserves_custom_pairs() {
        let layouts = [0x04090409, 0x04190419, 0xf0120419, 0xf0110409];
        assert_eq!(
            choose_layout(layouts[0], Layout::Russian, &layouts),
            Some(layouts[1])
        );
        assert_eq!(
            choose_layout(layouts[3], Layout::Russian, &layouts),
            Some(layouts[2])
        );
        assert_eq!(
            choose_layout(layouts[2], Layout::English, &layouts),
            Some(layouts[3])
        );
        assert_eq!(
            choose_layout(layouts[0], Layout::Russian, &layouts[..1]),
            None
        );
        assert_eq!(choose_layout(0x04070407, Layout::Russian, &layouts), None);
    }

    #[test]
    fn pairs_unicode_key_events_without_shortcuts() {
        let input = events("Яa");
        assert_eq!(input.len(), 4);
        for (i, event) in input.iter().enumerate() {
            let key = unsafe { event.Anonymous.ki };
            assert_eq!(key.wVk, 0);
            assert_eq!(key.wScan, if i < 2 { 'Я' as u16 } else { 97 });
            assert_eq!(
                key.dwFlags,
                KEYEVENTF_UNICODE | if i % 2 == 0 { 0 } else { KEYEVENTF_KEYUP }
            );
        }
    }
}
