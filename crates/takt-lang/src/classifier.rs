use crate::dict::{has_ru_suffix, is_en_word, is_ru_word};
use crate::keymap::{decode_en_to_ru_strict, decode_ru_to_en_strict};
use crate::ngram::{score_en_word, score_ru_word};
use takt_core::HotstringRule;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoDecision {
    Keep,
    SwitchToRu(String),
    SwitchToEn(String),
    FixCapsLock(String),
}

const RU_VOWELS: &[char] = &['а', 'е', 'ё', 'и', 'о', 'у', 'ы', 'э', 'ю', 'я'];
const EN_VOWELS: &[char] = &['a', 'e', 'i', 'o', 'u', 'y'];

const IMPOSSIBLE_EN_TRIGRAMS: &[&str] = &[
    "ghb", "rfr", "ltl", "cgf", "vjy", "xnj", "ghj", "ntk", "crj", "ckj", "pfy", "lfd", "gjz",
    "gjr", "yjh", "djj", "plh", "cjy", "gtw", "njk", "rjulf", "fkt", "fyl", "zdy", "cbv", "nt,",
    "vj;", "j[e", "cfv", "rnj", "xbn", "pf,", "gjb",
];

const IMPOSSIBLE_RU_BIGRAMS: &[&str] = &[
    "цщ", "пш", "кгы", "срк", "еуы", "пщщ", "руд", "ашд", "ыук", "дщп", "сфк", "ещт", "швл",
    "жиъ", "шиъ", "чы", "щы", "жы", "шы", "кы", "гы", "хы", "йы", "ьь", "ъъ", "ъа", "ъо", "ъи",
    "ъу", "ъы", "ъэ", "ыа", "ыо", "ыу", "ыи", "ыэ",
];

// 2-letter EN-layout sequences that are unambiguous Russian prepositions/particles/pronouns
// (never valid English words or common code identifiers).
const RU_UNAMBIGUOUS_2_EN: &[&str] = &[
    "yf", "yt", "gj", "yj", "lf", "pf", "lj", "jn", "bp", "ye", "jy", "nj", ";t", "kb", ",s",
    "dj", "rj", "cj", "j,", "b[", "bv", "tq", "ds", "e;", "nf", "nt", "ne", "f;", "j[", "f[",
    "'[",
];

// 1-letter and ambiguous 2-letter Russian prepositions/pronouns converted retroactively ONLY
// when immediately followed by a word that triggered EN->RU auto-switching.
const RU_RETRO_SHORT_EN: &[&str] = &["b", "f", "z", "d", "r", "c", "e", "j", "ns", "vs", "jq"];

pub fn convert_preceding_ru_short_word(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > 2 {
        return None;
    }
    if len == 2 && trimmed.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    if RU_RETRO_SHORT_EN.contains(&low.as_str()) {
        decode_en_to_ru_strict(trimmed)
    } else {
        None
    }
}

fn is_ru_vowel(c: char) -> bool {
    RU_VOWELS.contains(&c)
}

fn is_en_vowel(c: char) -> bool {
    EN_VOWELS.contains(&c)
}

fn is_internal_en_to_ru_punct(c: char) -> bool {
    matches!(c, '[' | ']' | ';' | '\'' | ',' | '.' | '`')
}

fn has_digits_or_url_markers(word: &str) -> bool {
    word.chars().any(|c| {
        c.is_ascii_digit() || matches!(c, '@' | '/' | '\\' | '_' | ':' | '=' | '+' | '#' | '%' | '&')
    })
}

fn is_short_all_caps_ascii(word: &str) -> bool {
    let chars: Vec<char> = word.chars().collect();
    chars.len() <= 5 && chars.iter().all(|c| c.is_ascii_uppercase())
}

fn is_mixed_camel_case(word: &str) -> bool {
    let mut saw_lower = false;
    let mut chars = word.chars();
    let Some(first) = chars.next() else { return false };
    if first.is_ascii_lowercase() {
        saw_lower = true;
    }
    for c in chars {
        if saw_lower && c.is_ascii_uppercase() {
            return true;
        }
        if c.is_ascii_lowercase() {
            saw_lower = true;
        }
    }
    false
}

fn has_impossible_ru(low: &str) -> bool {
    if let Some(first) = low.chars().next() {
        if matches!(first, 'ъ' | 'ь' | 'ы') {
            return true;
        }
    }
    IMPOSSIBLE_RU_BIGRAMS.iter().any(|bg| low.contains(bg))
}

fn has_impossible_en(low: &str) -> bool {
    IMPOSSIBLE_EN_TRIGRAMS.iter().any(|tg| low.contains(tg))
}

fn vowel_ratio(s: &str, pred: fn(char) -> bool) -> f32 {
    let total = s.chars().count();
    if total == 0 {
        return 0.0;
    }
    let v = s.chars().filter(|&c| pred(c)).count();
    v as f32 / total as f32
}

pub fn detect_capslock_inversion(word: &str) -> Option<String> {
    if has_digits_or_url_markers(word) {
        return None;
    }
    let chars: Vec<char> = word.chars().collect();
    if chars.len() < 3 || !chars.iter().all(|c| c.is_alphabetic()) {
        return None;
    }
    let all_ascii = chars.iter().all(|c| c.is_ascii_alphabetic());
    if all_ascii && chars.len() < 4 {
        return None;
    }
    if !chars[0].is_lowercase() || !chars[1..].iter().all(|c| c.is_uppercase()) {
        return None;
    }
    let mut out = String::with_capacity(word.len());
    for c in chars[0].to_uppercase() {
        out.push(c);
    }
    for &ch in &chars[1..] {
        for c in ch.to_lowercase() {
            out.push(c);
        }
    }
    Some(out)
}

pub fn classify_word(
    word: &str,
    min_len: usize,
    is_exception: impl Fn(&str) -> bool,
) -> AutoDecision {
    let trimmed = word.trim();
    let char_len = trimmed.chars().count();
    if char_len == 0 || char_len > 40 {
        return AutoDecision::Keep;
    }
    if is_exception(trimmed) {
        return AutoDecision::Keep;
    }
    // Layer 0 safety shields (digits, URLs, paths, acronyms, inverted CapsLock, camelCase)
    if has_digits_or_url_markers(trimmed) || is_short_all_caps_ascii(trimmed) {
        return AutoDecision::Keep;
    }
    // Fast-path: unambiguous 2-letter Russian prepositions/particles even when min_len == 3.
    if char_len == 2 {
        let low = trimmed.to_ascii_lowercase();
        if RU_UNAMBIGUOUS_2_EN.contains(&low.as_str()) {
            if let Some(ru) = decode_en_to_ru_strict(trimmed) {
                return AutoDecision::SwitchToRu(ru);
            }
        }
    }
    if char_len < min_len {
        return AutoDecision::Keep;
    }
    if let Some(fixed) = detect_capslock_inversion(trimmed) {
        return AutoDecision::FixCapsLock(fixed);
    }
    if is_mixed_camel_case(trimmed) {
        return AutoDecision::Keep;
    }

    let is_ascii_like = trimmed
        .chars()
        .all(|c| c.is_ascii_alphabetic() || is_internal_en_to_ru_punct(c));
    let is_cyrillic = trimmed
        .chars()
        .all(|c| ('\u{0400}'..='\u{04FF}').contains(&c));

    // Layer 1: EN -> RU detection
    if is_ascii_like {
        let low_en = trimmed.to_ascii_lowercase();
        if is_en_word(&low_en) {
            return AutoDecision::Keep;
        }
        let Some(ru_decoded) = decode_en_to_ru_strict(trimmed) else {
            return AutoDecision::Keep;
        };
        let low_ru = ru_decoded.to_lowercase();
        let ru_has_bad = has_impossible_ru(&low_ru);
        if ru_has_bad {
            return AutoDecision::Keep;
        }
        if is_ru_word(&low_ru) {
            return AutoDecision::SwitchToRu(ru_decoded);
        }

        let ru_vr = vowel_ratio(&low_ru, is_ru_vowel);
        let en_vr = vowel_ratio(&low_en, is_en_vowel);
        let has_punct_letter = trimmed.chars().any(is_internal_en_to_ru_punct);
        let en_s = score_en_word(&low_en);
        let ru_s = score_ru_word(&low_ru);
        let delta = ru_s - en_s;

        if has_punct_letter && char_len >= 3 && ru_vr >= 0.20 && ru_s >= -20 {
            return AutoDecision::SwitchToRu(ru_decoded);
        }
        if char_len >= 4 && ru_vr >= 0.20 && delta >= 35 && ru_s >= -15 {
            return AutoDecision::SwitchToRu(ru_decoded);
        }
        if char_len == 3 && ru_vr >= 0.30 && (en_vr == 0.0 || delta >= 65) && ru_s >= 0 {
            return AutoDecision::SwitchToRu(ru_decoded);
        }
        if has_ru_suffix(&low_ru) && ru_vr >= 0.24 && delta >= 15 {
            return AutoDecision::SwitchToRu(ru_decoded);
        }
        if ru_vr >= 0.25 && (en_vr == 0.0 || has_impossible_en(&low_en)) && delta >= 15 {
            return AutoDecision::SwitchToRu(ru_decoded);
        }
        return AutoDecision::Keep;
    }

    // Layer 2: RU -> EN detection
    if is_cyrillic {
        let low_ru = trimmed.to_lowercase();
        if is_ru_word(&low_ru) {
            return AutoDecision::Keep;
        }
        let Some(en_decoded) = decode_ru_to_en_strict(trimmed) else {
            return AutoDecision::Keep;
        };
        let low_en = en_decoded.to_ascii_lowercase();
        if is_en_word(&low_en) && (has_impossible_ru(&low_ru) || !has_ru_suffix(&low_ru)) {
            return AutoDecision::SwitchToEn(en_decoded);
        }
        if en_decoded.chars().all(|c| c.is_ascii_alphabetic()) && char_len >= 4 {
            let en_vr = vowel_ratio(&low_en, is_en_vowel);
            let en_s = score_en_word(&low_en);
            let ru_s = score_ru_word(&low_ru);
            let delta = en_s - ru_s;
            if en_vr >= 0.20 && delta >= 45 && en_s >= 0 && (has_impossible_ru(&low_ru) || ru_s < -15) {
                return AutoDecision::SwitchToEn(en_decoded);
            }
        }
    }

    AutoDecision::Keep
}

pub fn match_hotstring<'a>(word: &str, rules: &'a [HotstringRule]) -> Option<&'a HotstringRule> {
    rules.iter().find(|r| word == r.trigger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::convert_string;

    fn no_exc(_: &str) -> bool {
        false
    }

    #[test]
    fn switches_common_en_to_ru_mistakes() {
        for (raw, want) in [
            ("ghbdtn", "привет"),
            ("Ghbdtn", "Привет"),
            ("j[etyyj", "охуенно"),
            ("vj;yj", "можно"),
            ("cgfcb,j", "спасибо"),
            ("rfr", "как"),
            ("lfdfq", "давай"),
            ("gjyznyj", "понятно"),
            ("cfvf", "сама"),
            ("yjhv", "норм"),
            ("gjrf", "пока"),
            ("xnj", "что"),
        ] {
            assert_eq!(
                classify_word(raw, 3, no_exc),
                AutoDecision::SwitchToRu(want.to_string()),
                "failed for {raw}"
            );
        }
    }

    #[test]
    fn switches_common_ru_to_en_mistakes() {
        for (raw, want) in [
            ("руддщ", "hello"),
            ("цщкдв", "world"),
            ("сфкпщ", "cargo"),
            ("кгые", "rust"),
            ("пщщпду", "google"),
            ("еуые", "test"),
        ] {
            assert_eq!(
                classify_word(raw, 3, no_exc),
                AutoDecision::SwitchToEn(want.to_string()),
                "failed for {raw}"
            );
        }
    }

    #[test]
    fn broad_ru_recall_over_95_percent() {
        let ru_words = [
            "приложения", "приоритет", "слипает", "глючит", "странные", "показывает",
            "четверть", "режет", "пробелы", "двойному", "шифту", "ужасные", "машина",
            "телефон", "компьютер", "программа", "клавиатуру", "документ", "страница",
            "определить", "предложи", "остальное", "выводить", "сначала", "потом",
            "подряд", "простые", "забыл", "капсулы", "какое", "совсем", "непонятно",
            "подключение", "интеграция", "заставку", "постоянно", "ведет", "вопрос",
            "решение", "вариант", "настройка", "разговор", "сообщение", "работает",
            "открывает", "закрывает", "переключает", "проверяет", "исправляет", "запускает",
            "обновляет", "сохраняет", "удаляет", "добавляет", "изменяет", "включает",
            "выключает", "помогает", "красивый", "удобный", "быстрый", "медленный",
            "большой", "маленький", "дела", "порядок",
        ];
        let mut ok = 0usize;
        let mut missed = Vec::new();
        for want in ru_words {
            let typed_en = convert_string(want, true).text;
            let dec = classify_word(&typed_en, 3, no_exc);
            if dec == AutoDecision::SwitchToRu(want.to_string()) {
                ok += 1;
            } else {
                missed.push((want, typed_en, dec));
            }
        }
        let rate = (ok as f64 / ru_words.len() as f64) * 100.0;
        assert!(
            rate >= 95.0,
            "RU recall {rate:.1}% ({ok}/{}) < 95%; missed={missed:?}",
            ru_words.len()
        );
    }

    #[test]
    fn broad_en_recall_over_92_percent() {
        let en_words = [
            "hello", "world", "search", "python", "launcher", "keyboard", "function",
            "config", "windows", "string", "browser", "desktop", "project", "message",
            "settings", "command", "github", "commit", "branch", "docker", "server",
            "client", "folder", "button", "screen", "network",
        ];
        let mut ok = 0usize;
        let mut missed = Vec::new();
        for want in en_words {
            let typed_ru = convert_string(want, false).text;
            let dec = classify_word(&typed_ru, 3, no_exc);
            if dec == AutoDecision::SwitchToEn(want.to_string()) {
                ok += 1;
            } else {
                missed.push((want, typed_ru, dec));
            }
        }
        let rate = (ok as f64 / en_words.len() as f64) * 100.0;
        assert!(
            rate >= 92.0,
            "EN recall {rate:.1}% ({ok}/{}) < 92%; missed={missed:?}",
            en_words.len()
        );
    }

    #[test]
    fn false_positive_shields_keep_valid_and_code_tokens() {
        for safe in [
            "hello", "world", "cargo", "rust", "config",
            "kubernetes", "typescript", "postgresql", "antigravity", "middleware",
            "playwright", "refactoring", "benchmark", "mountain", "beautiful",
            "different", "important", "available", "wonderful", "developer",
            "API", "JSON", "VPN", "SQL", "HTTP",
            "camelCase", "snake_case", "https://github.com/foo", "pass1234", "v2", "ok", "id",
            "привет", "хорошо", "работает", "кнопка",
            "клавиатура", "приложение", "интеграция", "подключение", "автопереключение",
            "выгружается", "слипаются", "показывает", "определить", "удивительно",
            "программа", "компьютер", "переключает", "разговор", "документы",
        ] {
            assert_eq!(
                classify_word(safe, 3, no_exc),
                AutoDecision::Keep,
                "false switch on {safe}"
            );
        }
    }

    #[test]
    fn respects_exception_whitelist() {
        let dec = classify_word("ghbdtn", 3, |w| w.eq_ignore_ascii_case("ghbdtn"));
        assert_eq!(dec, AutoDecision::Keep);
    }

    #[test]
    fn matches_hotstring_rules() {
        let rules = vec![HotstringRule {
            trigger: "shrug".to_string(),
            replacement: "¯\\_(ツ)_/¯".to_string(),
        }];
        let m = match_hotstring("shrug", &rules).unwrap();
        assert_eq!(m.replacement, "¯\\_(ツ)_/¯");
        assert!(match_hotstring("Привет", &rules).is_none());
    }

    #[test]
    fn detects_capslock_inversion_safely() {
        assert_eq!(
            classify_word("пРИВЕТ", 3, no_exc),
            AutoDecision::FixCapsLock("Привет".to_string())
        );
        assert_eq!(
            classify_word("кАК", 3, no_exc),
            AutoDecision::FixCapsLock("Как".to_string())
        );
        assert_eq!(
            classify_word("hELLO", 3, no_exc),
            AutoDecision::FixCapsLock("Hello".to_string())
        );
        assert_eq!(classify_word("iOS", 3, no_exc), AutoDecision::Keep);
        assert_eq!(classify_word("camelCase", 3, no_exc), AutoDecision::Keep);
        assert_eq!(classify_word("Привет", 3, no_exc), AutoDecision::Keep);
        assert_eq!(classify_word("ALLCAPS", 3, no_exc), AutoDecision::Keep);
    }

    #[test]
    fn switches_unambiguous_two_letter_ru_prepositions() {
        for (raw, want) in [
            ("yf", "на"),
            ("Yt", "Не"),
            ("gj", "по"),
            ("yj", "но"),
            ("lf", "да"),
            ("pf", "за"),
            ("lj", "до"),
            ("jn", "от"),
            ("bp", "из"),
            (";t", "же"),
            (",s", "бы"),
        ] {
            assert_eq!(
                classify_word(raw, 3, no_exc),
                AutoDecision::SwitchToRu(want.to_string()),
                "failed for {raw}"
            );
        }
        for safe in ["in", "on", "at", "to", "is", "it", "ok", "id", "vs", "ns", "go", "no", "my", "we", "PR", "UI"] {
            assert_eq!(classify_word(safe, 3, no_exc), AutoDecision::Keep, "false switch on {safe}");
        }
    }

    #[test]
    fn converts_preceding_one_letter_and_ambiguous_short_ru_words() {
        assert_eq!(convert_preceding_ru_short_word("z").as_deref(), Some("я"));
        assert_eq!(convert_preceding_ru_short_word("F").as_deref(), Some("А"));
        assert_eq!(convert_preceding_ru_short_word("b").as_deref(), Some("и"));
        assert_eq!(convert_preceding_ru_short_word("d").as_deref(), Some("в"));
        assert_eq!(convert_preceding_ru_short_word("r").as_deref(), Some("к"));
        assert_eq!(convert_preceding_ru_short_word("c").as_deref(), Some("с"));
        assert_eq!(convert_preceding_ru_short_word("e").as_deref(), Some("у"));
        assert_eq!(convert_preceding_ru_short_word("j").as_deref(), Some("о"));
        assert_eq!(convert_preceding_ru_short_word("ns").as_deref(), Some("ты"));
        assert_eq!(convert_preceding_ru_short_word("vs").as_deref(), Some("мы"));
        assert_eq!(convert_preceding_ru_short_word("a"), None);
        assert_eq!(convert_preceding_ru_short_word("x"), None);
        assert_eq!(convert_preceding_ru_short_word("ok"), None);
        assert_eq!(convert_preceding_ru_short_word("VS"), None);
    }
}
