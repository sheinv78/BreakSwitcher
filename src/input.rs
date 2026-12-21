use crate::convert::{self, LIMIT, Layout, SELECTION_LIMIT};
use std::{
    ptr::null_mut,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};
use windows::Win32::{System::Com::*, UI::Accessibility::*};
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

mod clipboard;
pub mod hotkey;
mod native;
mod sound;
mod typing;
pub use typing::{REFRESH, Watch};

// Каждый запуск получает свой номер. Отложенная проверка из предыдущего
// запуска не должна завершить замену даже после быстрого снятия паузы.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn paused() -> bool {
    GENERATION.load(Ordering::Acquire) & 1 != 0
}

pub fn set_paused(value: bool) {
    // Управляет состоянием только поток трея.
    if paused() != value {
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

// Дескрипторы нужны только для сравнения с фокусом и запроса смены раскладки.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Focus {
    generation: u64,
    window: usize,
    field: usize,
    keyboard: usize,
}

impl Focus {
    fn snapshot() -> Option<(Self, GUITHREADINFO)> {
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
            Some((
                Self {
                    generation: GENERATION.load(Ordering::Acquire),
                    window: window as usize,
                    field: info.hwndFocus as usize,
                    keyboard,
                },
                info,
            ))
        }
    }

    fn current() -> Option<Self> {
        Self::snapshot().map(|(focus, _)| focus)
    }

    fn unchanged(self) -> bool {
        !paused()
            && Self::current() == Some(self)
            && [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_LBUTTON]
                .iter()
                .all(|&key| unsafe { GetAsyncKeyState(key as i32) >= 0 })
    }

    fn switch(self, target: usize) {
        if target != self.keyboard && !paused() && Self::current() == Some(self) {
            unsafe {
                PostMessageW(
                    self.field as _,
                    WM_INPUTLANGCHANGEREQUEST,
                    0,
                    target as isize,
                );
            }
        }
    }

    fn toggle(self) -> Option<usize> {
        let target = keyboard(self.keyboard, opposite(self.keyboard)?)?;
        if !self.unchanged() {
            return None;
        }
        self.switch(target);
        Some(target)
    }
}

fn opposite(current: usize) -> Option<Layout> {
    match language(current)? {
        Layout::Russian => Some(Layout::English),
        Layout::English => Some(Layout::Russian),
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
    let content = unsafe { range.GetText((SELECTION_LIMIT + 1) as i32).ok()? };
    if content.len() > SELECTION_LIMIT {
        return None;
    }
    String::from_utf16(&content).ok()
}

fn before_caret(field: &IUIAutomationTextRange, caret: &IUIAutomationTextRange) -> Option<String> {
    unsafe {
        let start = TextPatternRangeEndpoint_Start;
        let end = TextPatternRangeEndpoint_End;
        // В конце contenteditable Chromium может поместить курсор сразу
        // за последним текстовым узлом.
        let past_end = caret.CompareEndpoints(end, field, end).ok()? > 0;

        let mut count = (LIMIT + 1) as i32;
        while count > 0 {
            let prefix = caret.Clone().ok()?;
            prefix
                .MoveEndpointByUnit(start, TextUnit_Character, -count)
                .ok()?;
            // В Chromium шаг назад может попасть в переписку над полем.
            // Ограничиваем диапазон до GetText, пока текст ещё не прочитан.
            let position = prefix.CompareEndpoints(start, field, start).ok()?;
            if position < 0 {
                prefix.MoveEndpointByRange(start, field, start).ok()?;
            }
            if past_end {
                prefix.MoveEndpointByRange(end, field, end).ok()?;
            }
            let value = prefix.GetText((LIMIT + 2) as i32).ok()?;
            if value.len() <= LIMIT + 1 {
                let context = String::from_utf16(&value).ok()?;
                // В укороченном диапазоне нужно видеть границу слова,
                // иначе можно исправить только его хвост.
                let words = context.trim_end_matches([' ', '\u{a0}']);
                if position > 0 && !words.is_empty() && !words.contains(char::is_whitespace) {
                    return None;
                }
                return Some(context);
            }
            // Один TextUnit_Character может занимать несколько единиц UTF-16.
            // GetText обрезает конец, поэтому заново отсчитываем от курсора.
            count /= 2;
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Protected,
    ReadOnly,
    Text,
    Caret,
    LayoutOnly,
}

fn available(element: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<bool> {
    let value = unsafe { element.GetCurrentPropertyValue(id).ok()? };
    bool::try_from(&value).ok()
}

// Проверка возможностей не запрашивает ни значение поля, ни выделение.
// Ошибка провайдера не разрешает переход к исправлению по курсору.
fn access(element: &IUIAutomationElement, focus: Focus) -> Option<Access> {
    unsafe {
        if !element.CurrentIsEnabled().ok()?.as_bool() {
            return None;
        }
        if element.CurrentIsPassword().ok()?.as_bool() {
            return Some(Access::Protected);
        }
        if available(element, UIA_IsValuePatternAvailablePropertyId)? {
            let value = element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()?;
            if value.CurrentIsReadOnly().ok()?.as_bool() {
                return Some(Access::ReadOnly);
            }
        }
        if available(element, UIA_IsLegacyIAccessiblePatternAvailablePropertyId)? {
            let legacy = element
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
                .ok()?;
            let state = legacy.CurrentState().ok()?;
            if state & STATE_SYSTEM_PROTECTED != 0 {
                return Some(Access::Protected);
            }
            if state & STATE_SYSTEM_READONLY != 0 {
                return Some(Access::ReadOnly);
            }
        }
        if available(element, UIA_IsTextPatternAvailablePropertyId)? {
            return Some(Access::Text);
        }
        let kind = element.CurrentControlType().ok()?;
        let owner = element.CurrentNativeWindowHandle().ok()?.0 as usize;
        if [
            UIA_EditControlTypeId,
            UIA_DocumentControlTypeId,
            UIA_CustomControlTypeId,
            UIA_WindowControlTypeId,
            UIA_PaneControlTypeId,
        ]
        .contains(&kind)
            && element.CurrentHasKeyboardFocus().ok()?.as_bool()
            && (owner == focus.field || (owner == 0 && kind == UIA_EditControlTypeId))
        {
            Some(Access::Caret)
        } else {
            Some(Access::LayoutOnly)
        }
    }
}

fn automation() -> Option<IUIAutomation2> {
    unsafe {
        let client: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        client.SetConnectionTimeout(350).ok()?;
        client.SetTransactionTimeout(350).ok()?;
        Some(client)
    }
}

struct Edit {
    original: IUIAutomationTextRange,
    range: IUIAutomationTextRange,
    pattern: IUIAutomationTextPattern,
    before: String,
    after: String,
    target: Layout,
    selected: bool,
}

enum Action {
    Toggle,
    Replace(Edit),
}

impl Edit {
    fn read(element: &IUIAutomationElement) -> Option<Action> {
        unsafe {
            if element.CurrentIsPassword().ok()?.as_bool()
                || !element.CurrentIsEnabled().ok()?.as_bool()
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
                before_caret(&pattern.DocumentRange().ok()?, &original)?
            };
            // Пустой абзац Chromium иногда представлен символом объекта U+FFFC.
            if !selected && matches!(context.rsplit(['\n', '\r']).next()?.trim(), "" | "\u{fffc}") {
                return Some(Action::Toggle);
            }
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
            Some(Action::Replace(Self {
                original,
                range,
                pattern,
                before: change.original.to_owned(),
                after: change.replacement,
                target: change.target,
                selected,
            }))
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
                        dwExtraInfo: typing::OWN_INPUT,
                        ..Default::default()
                    },
                },
            })
        })
        .collect()
}

// При первом обращении к UI Automation Chromium (в том числе WebView в
// VS Code) может вернуть View, пока строит дерево доступности страницы.
fn focused_field(client: &IUIAutomation2, focus: Focus) -> Option<(IUIAutomationElement, Access)> {
    unsafe {
        let initial = client.GetFocusedElement().ok()?;
        let mode = access(&initial, focus)?;
        let pending = mode == Access::LayoutOnly
            && initial.CurrentControlType().ok() == Some(UIA_PaneControlTypeId)
            && initial
                .CurrentHasKeyboardFocus()
                .is_ok_and(|v| !v.as_bool())
            && initial.CurrentFrameworkId().is_ok_and(|id| id == "Chrome")
            && initial.CurrentClassName().is_ok_and(|name| name == "View");
        if !pending {
            return Some((initial, mode));
        }

        let deadline = Instant::now() + Duration::from_millis(100);
        let interval = Duration::from_millis(15);
        while Instant::now() + interval <= deadline {
            std::thread::sleep(interval);
            if !focus.unchanged() {
                return None;
            }
            let field = client.GetFocusedElement().ok()?;
            if client.CompareElements(&initial, &field).ok()?.as_bool() {
                continue;
            }
            // В одном HWND бывают разные панели. Принимаем только поле
            // с реальным фокусом внутри первоначального контейнера.
            if !field.CurrentHasKeyboardFocus().ok()?.as_bool()
                || field.CurrentControlType().ok()? != UIA_EditControlTypeId
                || !is_descendant(client, &initial, &field, deadline)?
                || !focus.unchanged()
            {
                return None;
            }
            let mode = access(&field, focus)?;
            // Запомненное по системному курсору слово относится к старому элементу.
            return (mode != Access::Caret).then_some((field, mode));
        }
        Some((initial, mode))
    }
}

fn is_descendant(
    client: &IUIAutomation2,
    container: &IUIAutomationElement,
    field: &IUIAutomationElement,
    deadline: Instant,
) -> Option<bool> {
    unsafe {
        let walker = client.RawViewWalker().ok()?;
        let mut node = field.clone();
        while Instant::now() < deadline {
            node = walker.GetParentElement(&node).ok()?;
            if client.CompareElements(container, &node).ok()?.as_bool() {
                return Some(true);
            }
        }
        Some(false)
    }
}

fn correct(focus: Focus, started: Instant, recent: Option<typing::Recent>) -> Option<usize> {
    unsafe {
        let client = automation()?;
        if !focus.unchanged() {
            return None;
        }
        let (element, mode) = focused_field(&client, focus)?;
        let same_field = || {
            let live = client.GetFocusedElement().ok()?;
            (client.CompareElements(&element, &live).ok()?.as_bool()
                && (mode == Access::Protected || !live.CurrentIsPassword().ok()?.as_bool())
                && live.CurrentIsEnabled().ok()?.as_bool()
                && started.elapsed() < Duration::from_millis(1200)
                && focus.unchanged())
            .then_some(live)
        };
        if !matches!(mode, Access::ReadOnly | Access::Protected) {
            let allowed = || same_field().and_then(|e| access(&e, focus)) == Some(mode);
            if native::is_scintilla(focus.field) {
                if !allowed() {
                    return None;
                }
                if let Some(target) =
                    native::scintilla(focus, started + Duration::from_millis(1200), allowed)?
                {
                    return Some(target);
                }
            } else if let Some(result) =
                clipboard::request(focus, &client, &element, recent.is_some(), allowed)
            {
                return result;
            }
        }
        match mode {
            Access::Protected | Access::LayoutOnly => {
                same_field()?;
                return focus.toggle();
            }
            Access::ReadOnly => return None,
            Access::Caret => {
                let live = same_field()?;
                if access(&live, focus)? != mode {
                    return None;
                }
                return match recent {
                    Some(word) => word.apply(focus, || {
                        same_field().and_then(|e| access(&e, focus)) == Some(Access::Caret)
                    }),
                    None => focus.toggle(),
                };
            }
            Access::Text => {}
        }
        let Action::Replace(edit) = Edit::read(&element)? else {
            same_field()?;
            return focus.toggle();
        };
        let target = keyboard(focus.keyboard, edit.target)?;
        if edit.selected && native::is_edit(focus.field) {
            if !edit.matches(&edit.original) {
                return None;
            }
            native::replace_edit(focus.field, &edit.before, &edit.after, || {
                same_field().and_then(|e| access(&e, focus)) == Some(Access::Text)
            })?;
            focus.switch(target);
            return Some(target);
        }
        // В произвольном поле перевод строки и табуляция могут отправить
        // сообщение или перенести фокус. Не эмулируем такие клавиши.
        if edit.after.chars().any(char::is_control) {
            return None;
        }
        let input = events(&edit.after);
        if !edit.matches(&edit.original) {
            return None;
        }
        same_field()?;
        if !edit.selected {
            edit.range.Select().ok()?;
        }
        // В Chromium результат Select приходит асинхронно. Ждём только пока
        // редактор показывает исходный курсор, чужое выделение не трогаем.
        let requested = Instant::now();
        loop {
            let live = same_field()?;
            let pattern = live
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let range = selection(&pattern)?;
            if range.Compare(&edit.range).ok()?.as_bool() && text(&range)? == edit.before {
                break;
            }
            if edit.selected
                || requested.elapsed() >= Duration::from_millis(300)
                || !range.Compare(&edit.original).ok()?.as_bool()
                || text(&edit.range)? != edit.before
            {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if access(&same_field()?, focus)? != Access::Text || !focus.unchanged() {
            return None;
        }
        let sent = SendInput(
            input.len() as u32,
            input.as_ptr(),
            size_of::<INPUT>() as i32,
        );
        if sent == 0 && !edit.selected && same_field().is_some() && edit.matches(&edit.range) {
            let _ = edit.original.Select();
        }
        if sent as usize != input.len() {
            return None;
        }
        focus.switch(target);
        Some(target)
    }
}

fn on_hotkey(focus: Focus) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if !focus.unchanged() {
        return;
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let started = Instant::now();
    let recent = typing::recent(focus);
    let play_sound = hotkey::settings().sound;
    // Запросы к провайдеру интерфейса выполняются вне потока трея.
    if std::thread::Builder::new()
        .spawn(move || {
            unsafe {
                if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                    let target = correct(focus, started, recent);
                    CoUninitialize();
                    if play_sound && let Some(target) = target {
                        sound::confirm(focus, target);
                    }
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
        use windows_sys::{
            Win32::UI::Controls::{EM_SETPASSWORDCHAR, EM_SETREADONLY, EM_SETSEL},
            core::w,
        };
        // Скрытые поля принадлежат только тесту. Фокус, клавиатуру и буфер не трогаем.
        let (tx, rx) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || unsafe {
            let rich = windows_sys::Win32::System::LibraryLoader::LoadLibraryW(w!("Msftedit.dll"));
            assert!(!rich.is_null());
            let fields = [
                (w!("EDIT"), 0),
                (w!("EDIT"), ES_PASSWORD),
                (w!("EDIT"), ES_READONLY),
                (w!("EDIT"), ES_MULTILINE | ES_AUTOVSCROLL),
                (w!("RICHEDIT50W"), ES_MULTILINE | ES_AUTOVSCROLL),
            ]
            .map(|(class, style)| {
                let field = CreateWindowExW(
                    0,
                    class,
                    w!("one Ghbdtn"),
                    WS_POPUP | (style | ES_AUTOHSCROLL) as u32,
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
                let [normal, password, locked, multiline, rich] = fields.map(|hwnd| {
                    client
                        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd as _))
                        .unwrap()
                });
                let root = client.GetRootElement().unwrap();
                let deadline = Instant::now() + Duration::from_secs(1);
                assert_eq!(is_descendant(&client, &root, &normal, deadline), Some(true));
                assert_ne!(
                    is_descendant(&client, &password, &normal, deadline),
                    Some(true)
                );
                assert_eq!(
                    is_descendant(&client, &root, &normal, Instant::now()),
                    Some(false)
                );
                let focus = Focus {
                    generation: 0,
                    window: fields[0],
                    field: fields[0],
                    keyboard: 0x409,
                };
                assert_eq!(access(&normal, focus), Some(Access::Text));
                assert_eq!(access(&password, focus), Some(Access::Protected));
                assert_eq!(access(&locked, focus), Some(Access::ReadOnly));
                assert!(Edit::read(&password).is_none());
                assert!(Edit::read(&locked).is_none());
                let read = |field: &IUIAutomationElement| match Edit::read(field) {
                    Some(Action::Replace(edit)) => edit,
                    _ => panic!("Expected editable text range"),
                };
                let edit = read(&normal);
                assert_eq!(edit.before, "Ghbdtn");
                assert_eq!(edit.after, "Привет");
                assert!(edit.matches(&edit.original));
                // Имитируем WebView: перед полем в общем дереве есть текст
                // «one », до которого можно дойти через MoveEndpointByUnit.
                let field = edit.pattern.DocumentRange().unwrap();
                field
                    .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, 4)
                    .unwrap();
                assert_eq!(
                    before_caret(&field, &edit.original).as_deref(),
                    Some("Ghbdtn")
                );
                field
                    .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, -1)
                    .unwrap();
                assert_eq!(
                    before_caret(&field, &edit.original).as_deref(),
                    Some("Ghbdt")
                );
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
                let reverse = read(&refresh());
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
                let selected = read(&normal);
                assert!(selected.selected);
                assert_eq!(selected.before, "one");
                // Проверяем смену свойств одного поля без смены дескриптора.
                let hwnd = fields[0] as _;
                SendMessageW(hwnd, EM_SETPASSWORDCHAR, '*' as usize, 0);
                assert_eq!(access(&refresh(), focus), Some(Access::Protected));
                assert!(Edit::read(&refresh()).is_none());
                SendMessageW(hwnd, EM_SETPASSWORDCHAR, 0, 0);
                assert_eq!(access(&refresh(), focus), Some(Access::Text));
                assert_eq!(read(&refresh()).before, "one");
                SendMessageW(hwnd, EM_SETREADONLY, 1, 0);
                assert_eq!(access(&refresh(), focus), Some(Access::ReadOnly));
                assert!(Edit::read(&refresh()).is_none());
                SendMessageW(hwnd, EM_SETREADONLY, 0, 0);
                SetWindowTextW(fields[0] as _, w!(""));
                assert!(matches!(Edit::read(&refresh()), Some(Action::Toggle)));
                assert!(native::is_edit(focus.field));
                let selected = "Ghbdtn? vbh! ".repeat(20);
                let initial = format!("one {selected}two");
                let value: Vec<_> = initial.encode_utf16().chain([0]).collect();
                SetWindowTextW(hwnd, value.as_ptr());
                SendMessageW(hwnd, EM_SETSEL, 4, (4 + selected.len()) as isize);
                let edit = read(&refresh());
                assert!(edit.selected);
                assert_eq!(edit.before, selected);
                assert_eq!(
                    GetWindowLongW(hwnd, GWL_STYLE) & (ES_PASSWORD | ES_READONLY),
                    0
                );
                let replace =
                    |valid| native::replace_edit(focus.field, &edit.before, &edit.after, || valid);
                assert!(replace(false).is_none());
                assert!(edit.matches(&edit.original));
                replace(true).unwrap();
                let reverse = read(&refresh());
                assert!(reverse.selected);
                assert_eq!(reverse.before, "Привет, мир! ".repeat(20));
                assert_eq!(reverse.after, selected);
                assert_ne!(SendMessageW(hwnd, WM_UNDO, 0, 0), 0);
                let mut content = vec![0u16; value.len()];
                GetWindowTextW(hwnd, content.as_mut_ptr(), content.len() as i32);
                assert_eq!(content, value);
                let overlong: Vec<_> = "a"
                    .repeat(SELECTION_LIMIT + 1)
                    .encode_utf16()
                    .chain([0])
                    .collect();
                SetWindowTextW(hwnd, overlong.as_ptr());
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                assert!(Edit::read(&refresh()).is_none());
                for (field, element) in [(fields[3], &multiline), (fields[4], &rich)] {
                    assert!(native::is_edit(field));
                    SetWindowTextW(field as _, w!("one Ghbdtn?\r\n\tvbh! 💡 two"));
                    // RichEdit нумерует перевод строки как одну позицию.
                    let end = if field == fields[3] { 21 } else { 20 };
                    SendMessageW(field as _, EM_SETSEL, 4, end);
                    let edit = read(element);
                    assert_eq!(edit.before.replace("\r\n", "\r"), "Ghbdtn?\r\tvbh! 💡");
                    native::replace_edit(field, &edit.before, &edit.after, || true).unwrap();
                    let refreshed = client
                        .ElementFromHandle(windows::Win32::Foundation::HWND(field as _))
                        .unwrap();
                    let reverse = read(&refreshed);
                    assert!(reverse.selected);
                    assert_eq!(reverse.before.replace("\r\n", "\r"), "Привет,\r\tмир! 💡");
                    assert_eq!(reverse.after, edit.before);
                }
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
    fn toggles_custom_pairs_only_for_supported_layouts() {
        assert_eq!(opposite(0xf0c00409), Some(Layout::Russian));
        assert_eq!(opposite(0xf0c10419), Some(Layout::English));
        assert_eq!(opposite(0x04070407), None);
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
