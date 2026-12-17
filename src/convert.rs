#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    English,
    Russian,
}

pub const LIMIT: usize = 128;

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

pub fn change(text: &str, selected: bool) -> Option<Change<'_>> {
    let original = if selected {
        text
    } else {
        // Пробелы после слова возвращаем вместе со словом, курсор остаётся на месте.
        let word_end = text.trim_end_matches([' ', '\u{a0}']);
        let word = word_end.rsplit(char::is_whitespace).next()?;
        &text[word_end.len() - word.len()..]
    };
    if original.chars().count() > LIMIT || original.chars().any(char::is_control) {
        return None;
    }
    let latin = original.chars().any(|c| c.is_ascii_alphabetic());
    let cyrillic = original.chars().any(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё'));
    let (source, dest, target) = match (latin, cyrillic) {
        (true, false) => (EN, RU, Layout::Russian),
        (false, true) => (RU, EN, Layout::English),
        _ => return None,
    };
    let replacement = original
        .chars()
        .map(|c| {
            if matches!(c, ' ' | '\u{a0}') {
                return Some(c);
            }
            let index = source.chars().position(|key| key == c)?;
            dest.chars().nth(index)
        })
        .collect::<Option<String>>()?;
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
        assert!(change("one\ntwo", true).is_none());
        assert!(change(&"a".repeat(LIMIT + 1), false).is_none());
        assert!(change(&"a".repeat(LIMIT), false).is_some());
    }
}
