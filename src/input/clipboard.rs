//! Редакторы, которые отдают выделение только по команде копирования.
use super::{Focus, keyboard, typing};
use crate::convert::{self, SELECTION_LIMIT};
use std::{
    path::Path,
    ptr::{null, null_mut},
    thread::sleep,
    time::{Duration, Instant},
};
use windows::Win32::{Foundation::HWND as AutomationWindow, UI::Accessibility::*};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, GlobalFree, HANDLE, HWND},
        Graphics::Gdi::DeleteObject,
        System::{DataExchange::*, Memory::*, Ole::*, Threading::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

#[derive(Clone, Copy, PartialEq)]
enum Editor {
    Code,
    JetBrains,
}

fn process(window: HWND) -> u32 {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(window, &mut id) };
    id
}

fn editor(pid: u32, element: &IUIAutomationElement) -> Option<Editor> {
    unsafe {
        let class = element.CurrentClassName().ok()?.to_string();
        let monaco = class
            .split_whitespace()
            .any(|c| matches!(c, "native-edit-context" | "inputarea"));
        if !monaco && !class.starts_with("SunAwt") {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut path = [0; 1024];
        let mut size = path.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16(&path[..size as usize])
            .ok()?
            .to_ascii_lowercase();
        match Path::new(&path).file_name()?.to_str()? {
            "code.exe" | "code - insiders.exe" if monaco => Some(Editor::Code),
            "rider64.exe" | "idea64.exe" | "rider.exe" | "idea.exe"
                if class.starts_with("SunAwt") =>
            {
                Some(Editor::JetBrains)
            }
            _ => None,
        }
    }
}

// В редакторе Monaco без поддержки экранного диктора TextPattern пуст.
// В строке состояния одного выделения есть строка, столбец и длина в скобках.
fn selected_length(label: &str) -> Option<usize> {
    let (position, rest) = label.split_once('(')?;
    let numbers = |part: &str| {
        part.split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<usize>().ok())
            .collect::<Vec<_>>()
    };
    let values = numbers(rest);
    let [length] = values.as_slice() else {
        return None;
    };
    let length = *length;
    (numbers(position).len() == 2 && (1..=SELECTION_LIMIT).contains(&length)).then_some(length)
}

fn status(client: &IUIAutomation2, focus: Focus) -> Option<String> {
    unsafe {
        let root = client
            .ElementFromHandle(AutomationWindow(focus.window as _))
            .ok()?;
        let condition = client
            .CreatePropertyCondition(
                UIA_AutomationIdPropertyId,
                &"status.editor.selection".into(),
            )
            .ok()?;
        let item = root.FindFirst(TreeScope_Descendants, &condition).ok()?;
        Some(item.CurrentName().ok()?.to_string())
    }
}

struct Open;

impl Open {
    fn acquire(window: HWND, ms: u64) -> Option<Self> {
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            if unsafe { OpenClipboard(window) } != 0 {
                return Some(Self);
            }
            if Instant::now() >= deadline {
                return None;
            }
            sleep(Duration::from_millis(5));
        }
    }

    fn formats(&self) -> Option<Vec<u32>> {
        let count = unsafe { CountClipboardFormats() };
        if !(0..=128).contains(&count) {
            return None;
        }
        let mut format = 0;
        let mut formats = Vec::new();
        for _ in 0..count {
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                return None;
            }
            formats.push(format);
        }
        Some(formats)
    }

    fn bytes(&self, format: u32, limit: usize) -> Option<Vec<u8>> {
        unsafe {
            let data = GetClipboardData(format);
            if data.is_null() {
                return None;
            }
            let size = GlobalSize(data);
            if size == 0 || size > limit {
                return None;
            }
            let ptr = GlobalLock(data);
            if ptr.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
            GlobalUnlock(data);
            Some(bytes)
        }
    }

    fn text(&self) -> Option<String> {
        let data = self.bytes(CF_UNICODETEXT as u32, SELECTION_LIMIT * 2 + 64)?;
        let units: Vec<_> = data
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = units.iter().position(|&u| u == 0)?;
        String::from_utf16(&units[..end]).ok()
    }

    fn jetbrains_selection(&self) -> Option<bool> {
        for id in self.formats()? {
            let mut name = [0; 512];
            let n = unsafe { GetClipboardFormatNameW(id, name.as_mut_ptr(), name.len() as i32) };
            if n > 0
                && String::from_utf16_lossy(&name[..n as usize])
                    .contains("CopyPasteOptionsTransferableData")
            {
                return explicit_selection(&self.bytes(id, 4096)?);
            }
        }
        None
    }
}

// В метаданных JetBrains последние поля сериализованной записи содержат
// признак автоматического копирования строки. Не десериализуем объекты Java.
fn explicit_selection(bytes: &[u8]) -> Option<bool> {
    let field = b"isCopiedFromEmptySelection";
    let offset = bytes
        .windows(field.len())
        .position(|value| value == field)?
        + field.len();
    match bytes.get(offset..offset + 3)? {
        [0x78, 0x70, 0] => Some(true),
        [0x78, 0x70, 1] => Some(false),
        _ => None,
    }
}

struct Data(u32, HANDLE);

impl Data {
    fn duplicate(format: u32, budget: &mut usize) -> Option<Self> {
        unsafe {
            let id = u16::try_from(format).ok()?;
            // Частные дескрипторы и метафайлы нельзя восстановить как HGLOBAL.
            if matches!(
                id,
                CF_OWNERDISPLAY
                    | CF_METAFILEPICT
                    | CF_ENHMETAFILE
                    | CF_DSPMETAFILEPICT
                    | CF_DSPENHMETAFILE
                    | CF_DSPBITMAP
                    | 0x200..=0x3ff
            ) {
                return None;
            }
            let source = GetClipboardData(format);
            if source.is_null() {
                return None;
            }
            if !matches!(id, CF_BITMAP | CF_PALETTE) {
                let size = GlobalSize(source);
                if size == 0 {
                    return None;
                }
                *budget = budget.checked_sub(size)?;
            }
            let handle = OleDuplicateData(source, id, GMEM_MOVEABLE);
            (!handle.is_null()).then_some(Self(format, handle))
        }
    }

    fn allocate(format: u32, bytes: &[u8]) -> Option<Self> {
        if format == 0 {
            return None;
        }
        unsafe {
            let data = Self(format, GlobalAlloc(GMEM_MOVEABLE, bytes.len()));
            if data.1.is_null() {
                return None;
            }
            let ptr = GlobalLock(data.1);
            if ptr.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            GlobalUnlock(data.1);
            Some(data)
        }
    }

    fn publish(&mut self) -> bool {
        if unsafe { SetClipboardData(self.0, self.1) }.is_null() {
            return false;
        }
        self.1 = null_mut();
        true
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        if !self.1.is_null() {
            unsafe {
                if matches!(self.0 as u16, CF_BITMAP | CF_PALETTE) {
                    DeleteObject(self.1);
                } else {
                    GlobalFree(self.1);
                }
            }
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn version() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

struct Backup {
    window: HWND,
    formats: Vec<Data>,
    expected: Option<u32>,
}

impl Backup {
    fn save(window: HWND) -> Option<(Self, u32)> {
        let open = Open::acquire(window, 100)?;
        let mut budget = 64 * 1024 * 1024;
        let formats = open
            .formats()?
            .into_iter()
            .map(|id| Data::duplicate(id, &mut budget))
            .collect::<Option<Vec<_>>>()?;
        Some((
            Self {
                window,
                formats,
                expected: None,
            },
            version(),
        ))
    }

    fn copy(&mut self, initial: u32, pid: u32) -> Option<Open> {
        let deadline = Instant::now() + Duration::from_millis(450);
        while version() == initial {
            if Instant::now() >= deadline {
                return None;
            }
            sleep(Duration::from_millis(5));
        }
        let open = Open::acquire(self.window, 200)?;
        if process(unsafe { GetClipboardOwner() }) != pid {
            return None;
        }
        self.expected = Some(version());
        Some(open)
    }

    fn prepare(&mut self, open: Open, text: &str) -> Option<()> {
        let bytes: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut data = Data::allocate(CF_UNICODETEXT as u32, &bytes)?;
        let exclude =
            unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
        let mut marker = Data::allocate(exclude, &[1, 0, 0, 0])?;
        if self.expected != Some(version()) || unsafe { EmptyClipboard() } == 0 {
            return None;
        }
        let success = marker.publish() && data.publish();
        // Windows добавляет производные текстовые форматы при CloseClipboard.
        // Номер версии до закрытия устаревает даже без постороннего копирования.
        drop(open);
        let current = version();
        self.expected = (unsafe { GetClipboardOwner() } == self.window).then_some(current);
        success.then_some(())
    }
}

impl Drop for Backup {
    fn drop(&mut self) {
        // После чужого копирования прежний буфер уже не актуален. Сравниваем
        // номер под блокировкой, чтобы не затереть новые данные между проверкой и записью.
        if let Some(expected) = self.expected
            && let Some(_open) = Open::acquire(self.window, 1000)
            && version() == expected
            && unsafe { EmptyClipboard() } != 0
        {
            for data in &mut self.formats {
                data.publish();
            }
        }
    }
}

fn shortcut(key: u16) -> bool {
    let inputs = [
        (VK_CONTROL, 0),
        (key, 0),
        (key, KEYEVENTF_KEYUP),
        (VK_CONTROL, KEYEVENTF_KEYUP),
    ]
    .map(|(vk, flags)| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                dwExtraInfo: typing::OWN_INPUT,
                ..Default::default()
            },
        },
    });
    unsafe { SendInput(4, inputs.as_ptr(), size_of::<INPUT>() as i32) == 4 }
}

fn last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    (unsafe { GetLastInputInfo(&mut info) } != 0).then_some(info.dwTime)
}

// Внешний None возвращает управление обычной обработке слова.
// После подтверждения выделения отказы не должны менять последнее слово.
pub(super) fn request(
    focus: Focus,
    client: &IUIAutomation2,
    element: &IUIAutomationElement,
    recent: bool,
    allowed: impl Fn() -> bool,
) -> Option<Option<usize>> {
    let pid = process(focus.window as _);
    let kind = editor(pid, element)?;
    let label = match kind {
        Editor::Code => {
            let label = status(client, focus)?;
            selected_length(&label)?;
            Some(label)
        }
        Editor::JetBrains if recent => return None,
        Editor::JetBrains => None,
    };
    let window = unsafe { FindWindowW(w!("BreakSwitcher.Tray"), null()) };
    if window.is_null() || process(window) != std::process::id() {
        return Some(None);
    }
    let Some((mut saved, initial)) = Backup::save(window) else {
        return Some(None);
    };
    if !allowed() || !focus.unchanged() || version() != initial || !shortcut(VK_C) {
        return Some(None);
    }
    let copied_at = last_input();
    let Some(open) = saved.copy(initial, pid) else {
        return if kind == Editor::JetBrains && version() == initial {
            None
        } else {
            Some(None)
        };
    };
    let text = open.text();
    let selected = match &label {
        Some(label) => Some(text.as_ref().is_some_and(|s| {
            let length = s.encode_utf16().count();
            selected_length(label)
                .is_some_and(|n| n == length || n == length - s.matches("\r\n").count())
        })),
        None => open.jetbrains_selection(),
    };
    saved.expected = Some(version());
    if selected == Some(false) && kind == Editor::JetBrains {
        return None;
    }
    if selected != Some(true) {
        return Some(None);
    }
    let Some(change) = text.as_deref().and_then(convert::selection) else {
        return Some(None);
    };
    let Some(target) = keyboard(focus.keyboard, change.target) else {
        return Some(None);
    };
    if saved.prepare(open, &change.replacement).is_none()
        || !allowed()
        || label
            .as_ref()
            .is_some_and(|old| status(client, focus).as_ref() != Some(old))
        || !focus.unchanged()
        || copied_at.is_none()
        || last_input() != copied_at
        || saved.expected != Some(version())
        || !shortcut(VK_V)
    {
        return Some(None);
    }
    // В VS Code ждём подтверждения, что вставка сняла выделение. В редакторах
    // JetBrains такого индикатора в UI Automation нет.
    if let Some(label) = label {
        let deadline = Instant::now() + Duration::from_millis(650);
        loop {
            sleep(Duration::from_millis(25));
            if !focus.unchanged() || saved.expected != Some(version()) {
                return Some(None);
            }
            if status(client, focus).is_some_and(|live| live != label && !live.contains('(')) {
                break;
            }
            if Instant::now() >= deadline {
                return Some(None);
            }
        }
    } else {
        sleep(Duration::from_millis(300));
    }
    drop(saved);
    focus.switch(target);
    Some(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_formats_and_does_not_overwrite_another_copy() {
        use windows_sys::Win32::{Foundation::GENERIC_ALL, System::StationsAndDesktops::*};
        // Станция окон владеет отдельным буфером. Создаём её в дочернем
        // процессе, чтобы не менять станцию остальных параллельных тестов.
        if std::env::var_os("BREAK_TEST_STATION").is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .env("BREAK_TEST_STATION", "1")
                .arg("preserves_formats_and_does_not_overwrite_another_copy")
                .status()
                .unwrap();
            assert!(result.success());
            return;
        }
        unsafe {
            let station = CreateWindowStationW(null(), 0, GENERIC_ALL, null());
            assert!(!station.is_null());
            let mut flags = USEROBJECTFLAGS::default();
            assert_ne!(
                GetUserObjectInformationW(
                    station,
                    UOI_FLAGS,
                    (&raw mut flags).cast(),
                    size_of::<USEROBJECTFLAGS>() as u32,
                    null_mut()
                ),
                0
            );
            assert_eq!(flags.dwFlags & WSF_VISIBLE as u32, 0);
            assert_ne!(SetProcessWindowStation(station), 0);
            let desktop = CreateDesktopW(w!("Default"), null(), null(), 0, GENERIC_ALL, null());
            assert!(!desktop.is_null());
            assert_ne!(SetThreadDesktop(desktop), 0);
            let window = CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!window.is_null());
            let custom = RegisterClipboardFormatW(w!("BreakSwitcher.Test"));
            let put = |value: &str| {
                let _open = Open::acquire(window, 50).unwrap();
                assert_ne!(EmptyClipboard(), 0);
                let bytes: Vec<_> = value
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                assert!(
                    Data::allocate(CF_UNICODETEXT as u32, &bytes)
                        .unwrap()
                        .publish()
                );
                assert!(Data::allocate(custom, b"testdata").unwrap().publish());
            };
            for overwrite in [false, true] {
                put("original 💡");
                let (mut saved, initial) = Backup::save(window).unwrap();
                put("Ghbdtn");
                let open = saved.copy(initial, std::process::id()).unwrap();
                assert_eq!(open.text().as_deref(), Some("Ghbdtn"));
                saved.prepare(open, "Привет").unwrap();
                assert_eq!(
                    Open::acquire(window, 50).unwrap().text().as_deref(),
                    Some("Привет")
                );
                if overwrite {
                    put("new copy");
                }
                drop(saved);
                let restored = Open::acquire(window, 50).unwrap();
                assert_eq!(
                    restored.text().as_deref(),
                    Some(if overwrite {
                        "new copy"
                    } else {
                        "original 💡"
                    })
                );
                assert!(restored.bytes(custom, 50).unwrap().starts_with(b"testdata"));
            }
            DestroyWindow(window);
        }
    }

    #[test]
    fn requires_a_single_selection_in_the_code_status_bar() {
        assert_eq!(selected_length("Ln 1, Col 18 (12 selected)"), Some(12));
        assert_eq!(
            selected_length("Строка 1, столбец 18 (выделено 12)"),
            Some(12)
        );
        for label in [
            "Ln 1, Col 18",
            "2 selections (4 characters selected)",
            "Ln 1, Col 18 (0 selected)",
            "Ln 1, Col 18 (16385 selected)",
        ] {
            assert_eq!(selected_length(label), None);
        }
    }

    #[test]
    fn distinguishes_jetbrains_line_copy_from_explicit_selection() {
        assert_eq!(
            explicit_selection(b"isCopiedFromEmptySelectionxp\0"),
            Some(true)
        );
        assert_eq!(
            explicit_selection(b"isCopiedFromEmptySelectionxp\x01"),
            Some(false)
        );
        assert_eq!(explicit_selection(b"isCopiedFromEmptySelection"), None);
        assert_eq!(explicit_selection(b"unknown"), None);
    }
}
