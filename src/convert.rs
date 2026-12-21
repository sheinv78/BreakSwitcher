#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    English,
    Russian,
}

pub const LIMIT: usize = 128;
// Размер выделения считаем в единицах UTF-16, как в текстовых полях Windows.
pub const SELECTION_LIMIT: usize = 16 * 1024;

// Строки идут в порядке физических клавиш. Вторая половина — с Shift.
const EN: &str = concat!(
    "`1234567890-=qwertyuiop[]\\asdfghjkl;'zxcvbnm,./",
    "~!@#$%^&*()_+QWERTYUIOP{}|ASDFGHJKL:\"ZXCVBNM<>?"
);
const RU: &str = concat!(
    "ё1234567890-=йцукенгшщзхъ\\фывапролджэячсмитьбю.",
    "Ё!\"№;%:?*()_+ЙЦУКЕНГШЩЗХЪ/ФЫВАПРОЛДЖЭЯЧСМИТЬБЮ,"
);

pub struct Change<'a> {
    pub original: &'a str,
    pub replacement: String,
    pub target: Layout,
}

fn target_for_letter(c: char) -> Option<Layout> {
    match c {
        'a'..='z' | 'A'..='Z' => Some(Layout::Russian),
        'А'..='я' | 'Ё' | 'ё' => Some(Layout::English),
        _ => None,
    }
}

fn by_key(c: char, target: Layout) -> Option<char> {
    let (from, to) = match target {
        Layout::Russian => (EN, RU),
        Layout::English => (RU, EN),
    };
    from.chars()
        .zip(to.chars())
        .find_map(|(key, value)| (key == c).then_some(value))
}

pub fn change(text: &str, selected: bool) -> Option<Change<'_>> {
    if selected {
        return selection(text);
    }
    // Пробелы после слова возвращаем вместе со словом, курсор остаётся на месте.
    let word_end = text.trim_end_matches([' ', '\u{a0}']);
    let word = word_end.rsplit(char::is_whitespace).next()?;
    let original = &text[word_end.len() - word.len()..];
    if original.chars().count() > LIMIT {
        return None;
    }
    let target = original.chars().find_map(target_for_letter)?;
    let replacement = original
        .chars()
        .map(|c| match c {
            ' ' | '\u{a0}' => Some(c),
            _ => by_key(c, target),
        })
        .collect::<Option<String>>()?;
    Some(Change {
        original,
        replacement,
        target,
    })
}

pub fn selection(original: &str) -> Option<Change<'_>> {
    if original.encode_utf16().count() > SELECTION_LIMIT {
        return None;
    }
    // Явное выделение может содержать обе раскладки. Знаки препинания
    // переводим по последней букве, а до первой буквы — по ней самой.
    let mut target = original.chars().find_map(target_for_letter)?;
    let mut replacement = String::with_capacity(original.len());
    for c in original.chars() {
        if (c.is_control() && !matches!(c, '\t' | '\r' | '\n')) || c == '\u{fffc}' {
            return None;
        }
        if let Some(next) = target_for_letter(c) {
            target = next;
        }
        replacement.push(by_key(c, target).unwrap_or(c));
    }
    Some(Change {
        original,
        replacement,
        target,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_only_the_last_word_and_keeps_spaces() {
        let result = change("abc\nТекст Ghbdtn  ", false).unwrap();
        assert_eq!(result.original, "Ghbdtn  ");
        assert_eq!(result.replacement, "Привет  ");
        assert_eq!(result.target, Layout::Russian);
        assert_eq!(change("руддщ", false).unwrap().replacement, "hello");
        assert_eq!(
            change("one ghbdtn\u{a0}", false).unwrap().replacement,
            "привет\u{a0}"
        );
    }

    #[test]
    fn keeps_case_and_converts_punctuation_by_key() {
        assert_eq!(
            change("Ghbdtn? vbh!", true).unwrap().replacement,
            "Привет, мир!"
        );
        assert_eq!(change("~;[',.Q", false).unwrap().replacement, "ЁжхэбюЙ");
        assert_eq!(change("Vjcrdf", false).unwrap().replacement, "Москва");
    }

    #[test]
    fn maps_every_physical_key_in_both_directions() {
        assert_eq!(EN.chars().count(), RU.chars().count());
        for (en, ru) in EN.chars().zip(RU.chars()) {
            assert_eq!(
                change(&format!("a{en}"), true).unwrap().replacement,
                format!("ф{ru}")
            );
            assert_eq!(
                change(&format!("ф{ru}"), true).unwrap().replacement,
                format!("a{en}")
            );
        }
    }

    #[test]
    fn ignores_ambiguous_or_unsupported_input() {
        for text in ["", "  ", "123", "😀", "aб", "last\n", "a💡", "café"] {
            assert!(change(text, false).is_none());
        }
        assert!(change(&"a".repeat(LIMIT + 1), false).is_none());
        assert!(change(&"a".repeat(LIMIT), false).is_some());
    }

    #[test]
    fn converts_whole_selections_and_preserves_line_breaks_tabs_and_other_characters() {
        let text = "Ghbdtn? vbh!\r\n\tруддщ 💡\n\u{a0}ghbdtn";
        let converted = selection(text).unwrap();
        assert_eq!(converted.original, text);
        assert_eq!(
            converted.replacement,
            "Привет, мир!\r\n\thello 💡\n\u{a0}привет"
        );
        assert_eq!(converted.target, Layout::Russian);
        assert_eq!(selection(&converted.replacement).unwrap().replacement, text);
        assert_eq!(selection("ghbdtn Руддщ").unwrap().target, Layout::English);
    }

    #[test]
    fn never_processes_only_part_of_a_selection() {
        let text = format!("{}💡", "a".repeat(SELECTION_LIMIT - 2));
        assert_eq!(
            selection(&text).unwrap().replacement,
            text.replace('a', "ф")
        );
        assert!(selection(&(text + "a")).is_none());
        for value in ["", "123", "💡", "a\0b", "a\u{fffc}", "ghbdtn\u{1b}"] {
            assert!(selection(value).is_none());
        }
    }
}
