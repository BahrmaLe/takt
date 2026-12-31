#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Converted {
    pub text: String,
    pub target_is_ru: bool,
    pub ru_count: usize,
    pub en_count: usize,
}

const EN_LAYOUT: &[char] = &[
    'q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p', '[', ']', 'a', 's', 'd', 'f', 'g', 'h', 'j',
    'k', 'l', ';', '\'', 'z', 'x', 'c', 'v', 'b', 'n', 'm', ',', '.', '/', '`', 'Q', 'W', 'E', 'R',
    'T', 'Y', 'U', 'I', 'O', 'P', '{', '}', 'A', 'S', 'D', 'F', 'G', 'H', 'J', 'K', 'L', ':', '"',
    'Z', 'X', 'C', 'V', 'B', 'N', 'M', '<', '>', '?', '~', '@', '#', '$', '^', '&',
];

const RU_LAYOUT: &[char] = &[
    'й', 'ц', 'у', 'к', 'е', 'н', 'г', 'ш', 'щ', 'з', 'х', 'ъ', 'ф', 'ы', 'в', 'а', 'п', 'р', 'о',
    'л', 'д', 'ж', 'э', 'я', 'ч', 'с', 'м', 'и', 'т', 'ь', 'б', 'ю', '.', 'ё', 'Й', 'Ц', 'У', 'К',
    'Е', 'Н', 'Г', 'Ш', 'Щ', 'З', 'Х', 'Ъ', 'Ф', 'Ы', 'В', 'А', 'П', 'Р', 'О', 'Л', 'Д', 'Ж', 'Э',
    'Я', 'Ч', 'С', 'М', 'И', 'Т', 'Ь', 'Б', 'Ю', ',', 'Ё', '"', '№', ';', ':', '?',
];

fn find_pos(table: &[char], ch: char) -> Option<usize> {
    table.iter().position(|&c| c == ch)
}

pub fn en_char_to_ru(ch: char) -> Option<char> {
    find_pos(EN_LAYOUT, ch).map(|i| RU_LAYOUT[i])
}

pub fn ru_char_to_en(ch: char) -> Option<char> {
    find_pos(RU_LAYOUT, ch).map(|i| EN_LAYOUT[i])
}

pub fn convert_string(input: &str, active_is_ru: bool) -> Converted {
    if input == "." {
        return Converted {
            text: "/".to_string(),
            target_is_ru: false,
            ru_count: 0,
            en_count: 1,
        };
    }

    let mut pure_en = 0usize;
    let mut pure_ru = 0usize;
    for ch in input.chars() {
        let pe = find_pos(EN_LAYOUT, ch).is_some();
        let pr = find_pos(RU_LAYOUT, ch).is_some();
        if pe && !pr {
            pure_en += 1;
        } else if pr && !pe {
            pure_ru += 1;
        }
    }

    let from_ru_to_en = if pure_en == 0 && pure_ru == 0 {
        active_is_ru
    } else {
        pure_ru > pure_en
    };

    let mut text = String::with_capacity(input.len());
    let mut ru_count = 0usize;
    let mut en_count = 0usize;

    for ch in input.chars() {
        if from_ru_to_en {
            if let Some(i) = find_pos(RU_LAYOUT, ch) {
                text.push(EN_LAYOUT[i]);
                en_count += 1;
            } else if let Some(i) = find_pos(EN_LAYOUT, ch) {
                text.push(RU_LAYOUT[i]);
                ru_count += 1;
            } else {
                text.push(ch);
            }
        } else if let Some(i) = find_pos(EN_LAYOUT, ch) {
            text.push(RU_LAYOUT[i]);
            ru_count += 1;
        } else if let Some(i) = find_pos(RU_LAYOUT, ch) {
            text.push(EN_LAYOUT[i]);
            en_count += 1;
        } else {
            text.push(ch);
        }
    }

    Converted {
        text,
        target_is_ru: ru_count >= en_count,
        ru_count,
        en_count,
    }
}

pub fn decode_en_to_ru_strict(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if let Some(r) = en_char_to_ru(ch) {
            out.push(r);
        } else {
            return None;
        }
    }
    Some(out)
}

pub fn decode_ru_to_en_strict(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if let Some(e) = ru_char_to_en(ch) {
            out.push(e);
        } else {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bidirectional_and_preserves_case() {
        assert_eq!(convert_string("ghbdtn", false).text, "привет");
        assert_eq!(convert_string("Ghbdtn", false).text, "Привет");
        assert_eq!(convert_string("j[etyyj", false).text, "охуенно");
        assert_eq!(convert_string("vj;yj", false).text, "можно");
        assert_eq!(convert_string("cgfcb,j", false).text, "спасибо");
        assert_eq!(convert_string("руддщ", true).text, "hello");
        assert_eq!(convert_string("Сфкпщ", true).text, "Cargo");
        assert_eq!(convert_string(".", true).text, "/");
    }
}
