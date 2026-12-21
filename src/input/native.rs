//! Замена подтверждённого выделения одной операцией с поддержкой отмены.
use super::{Focus, keyboard};
use crate::convert::{self, SELECTION_LIMIT};
use std::time::Instant;
use windows_sys::Win32::UI::{
    Controls::{EM_GETPASSWORDCHAR, EM_GETSEL, EM_REPLACESEL, EM_SETSEL},
    WindowsAndMessaging::*,
};

fn class(field: usize) -> String {
    let mut name = [0; 128];
    let len = unsafe { RealGetWindowClassW(field as _, name.as_mut_ptr(), name.len() as u32) };
    String::from_utf16_lossy(&name[..len as usize]).to_ascii_lowercase()
}

fn message(field: usize, id: u32, w: usize, l: isize) -> Option<usize> {
    let mut result = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            field as _,
            id,
            w,
            l,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            150,
            &mut result,
        )
    };
    (ok != 0).then_some(result)
}

pub(super) fn is_edit(field: usize) -> bool {
    let name = class(field);
    matches!(
        name.as_str(),
        "edit" | "richedit20w" | "richedit50w" | "richeditd2dpt"
    ) || name.starts_with("windowsforms10.edit.")
        || name.starts_with("windowsforms10.richedit")
}

fn edit_bounds(field: usize) -> Option<(u32, u32)> {
    let mut start = 0u32;
    let mut end = 0u32;
    message(
        field,
        EM_GETSEL,
        (&raw mut start) as usize,
        (&raw mut end) as isize,
    )?;
    Some((start, end))
}

pub(super) fn replace_edit(
    field: usize,
    before: &str,
    after: &str,
    unchanged: impl Fn() -> bool,
) -> Option<()> {
    let (start, end) = edit_bounds(field)?;
    // RichEdit может считать CRLF одним символом.
    let units = before.encode_utf16().count();
    let span = end.checked_sub(start)? as usize;
    if span == 0 || (span != units && span != units - before.matches("\r\n").count()) {
        return None;
    }
    let input: Vec<_> = after.encode_utf16().chain([0]).collect();
    let style = unsafe { GetWindowLongW(field as _, GWL_STYLE) };
    // Однострочное поле без прокрутки обрезает более широкие буквы по правому краю.
    if style & (ES_MULTILINE | ES_AUTOHSCROLL) == 0 {
        return None;
    }
    if style & (ES_PASSWORD | ES_READONLY) != 0
        || message(field, EM_GETPASSWORDCHAR, 0, 0)? != 0
        || !unchanged()
        || edit_bounds(field)? != (start, end)
    {
        return None;
    }
    message(field, EM_REPLACESEL, 1, input.as_ptr() as isize)?;
    if edit_bounds(field)? != (end, end) {
        return None;
    }
    if unchanged() {
        message(field, EM_SETSEL, start as usize, end as isize)?;
    }
    Some(())
}

const SCI_GETCHARAT: u32 = 2007;
const SCI_GETCODEPAGE: u32 = 2137;
const SCI_GETREADONLY: u32 = 2140;
const SCI_GETSELECTIONSTART: u32 = 2143;
const SCI_GETSELECTIONEND: u32 = 2145;
const SCI_SETSEL: u32 = 2160;
const SCI_GETSELECTIONMODE: u32 = 2423;
const SCI_GETSELECTIONS: u32 = 2570;

pub(super) fn is_scintilla(field: usize) -> bool {
    class(field) == "scintilla"
}

fn sci_bounds(field: usize) -> Option<(usize, usize)> {
    let get = |id| message(field, id, 0, 0);
    if get(SCI_GETREADONLY)? != 0 || get(SCI_GETSELECTIONS)? != 1 || get(SCI_GETSELECTIONMODE)? != 0
    {
        return None;
    }
    Some((get(SCI_GETSELECTIONSTART)?, get(SCI_GETSELECTIONEND)?))
}

// Scintilla принимает EM_REPLACESEL в кодировке документа. Для межпроцессной
// передачи через SendMessageW выравниваем байты UTF-8 и добавляем нулевой WCHAR.
fn utf8_message(value: &str) -> Vec<u16> {
    value
        .as_bytes()
        .chunks(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]))
        .chain([0])
        .collect()
}

// None означает отказ. Только подтверждённое отсутствие выделения разрешает
// переход к обычному исправлению слова.
pub(super) fn scintilla(
    focus: Focus,
    deadline: Instant,
    same_field: impl Fn() -> bool,
) -> Option<Option<usize>> {
    let field = focus.field;
    let (start, end) = sci_bounds(field)?;
    if start == end {
        return Some(None);
    }
    if end.checked_sub(start)? > SELECTION_LIMIT * 3
        || message(field, SCI_GETCODEPAGE, 0, 0)? != 65001
    {
        return None;
    }
    // Получаем только байты выделения. Указатель SCI_GETSELTEXT принадлежал бы
    // другому процессу, поэтому используем запросы с числовым результатом.
    let read = || {
        let mut bytes = Vec::with_capacity(end - start);
        for pos in start..end {
            if Instant::now() >= deadline || (pos - start) % 128 == 0 && !focus.unchanged() {
                return None;
            }
            bytes.push(message(field, SCI_GETCHARAT, pos, 0)? as u8);
        }
        String::from_utf8(bytes).ok()
    };
    let before = read()?;
    let change = convert::selection(&before)?;
    let target = keyboard(focus.keyboard, change.target)?;
    let input = utf8_message(&change.replacement);
    let new_end = start.checked_add(change.replacement.len())?;
    if sci_bounds(field)? != (start, end)
        || read()? != before
        || !same_field()
        || sci_bounds(field)? != (start, end)
        || !focus.unchanged()
    {
        return None;
    }
    message(field, EM_REPLACESEL, 1, input.as_ptr() as isize)?;
    if sci_bounds(field)? != (new_end, new_end) {
        return None;
    }
    if focus.unchanged() {
        message(field, SCI_SETSEL, start, new_end as isize)?;
    }
    focus.switch(target);
    Some(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_even_and_odd_utf8_byte_counts_over_the_window_message() {
        for value in ["Привет", "Привет!", "Ё\r\nЯ\t💡abc"] {
            let data = utf8_message(value);
            let bytes: Vec<_> = data.into_iter().flat_map(u16::to_le_bytes).collect();
            assert_eq!(&bytes[..value.len()], value.as_bytes());
            assert!(bytes[value.len()..].iter().all(|&b| b == 0));
        }
    }
}
