// Compact sorted core RU/EN vocabularies (binary-search O(log N), zero heap alloc).

pub const EN_CORE: &[&str] = &[
    "about", "above", "accept", "access", "account", "action", "active", "add", "address", "admin",
    "after", "again", "agent", "all", "allow", "also", "always", "and", "antigravity", "api",
    "app", "apple", "apply", "apps", "archive", "are", "area", "argus", "arke", "array",
    "ask", "async", "audio", "auth", "auto", "await", "back", "backup", "bad", "badge",
    "bar", "base", "batch", "because", "before", "being", "benchmark", "best", "better", "between",
    "big", "binary", "block", "blur", "body", "bold", "bool", "boot", "border", "both",
    "bottom", "box", "branch", "break", "browser", "buffer", "bug", "build", "but", "button",
    "buy", "byte", "cache", "call", "can", "cancel", "car", "card", "cargo",
    "case", "cat", "change", "channel", "char", "chat", "check", "chrome", "chunk", "clean",
    "clear", "cli", "click", "client", "clip", "clipboard", "clone", "close", "cloud", "cmd",
    "code", "color", "column", "command", "commit", "common", "config", "connect", "console", "const",
    "content", "context", "control", "convert", "copy", "core", "could", "count", "cpu", "crash",
    "create", "cron", "css", "csv", "ctrl", "current", "cursor", "custom", "cut", "dark",
    "data", "date", "day", "debug", "default", "delay", "delete", "deploy", "design", "desktop",
    "dev", "device", "dialog", "did", "diff", "dir", "disk", "dll", "dns", "doc",
    "docker", "docs", "dog", "dom", "domain", "done", "down", "draft", "drag", "draw",
    "drive", "drop", "each", "eat", "edge", "edit", "editor", "email", "empty", "enable",
    "end", "engine", "enter", "enum", "env", "error", "esc", "even", "event", "every",
    "exact", "exe", "exit", "export", "eye", "false", "faq", "far", "fast", "feature",
    "fetch", "few", "field", "file", "files", "filter", "final", "find", "first", "fix",
    "flag", "flow", "fly", "focus", "folder", "font", "foo", "for", "force", "form",
    "format", "found", "frame", "free", "from", "full", "fun", "func", "game", "gate",
    "get", "gif", "git", "github", "glass", "global", "good", "google", "got", "gpu",
    "graph", "grep", "grid", "group", "guard", "gui", "hack", "had", "handle", "has",
    "hash", "have", "head", "header", "height", "hello", "help", "her", "here", "hex",
    "hidden", "hiddify", "hide", "high", "him", "his", "history", "hit", "home", "hook",
    "host", "hot", "hotkey", "hover", "how", "html", "http", "https", "icon", "icons",
    "ide", "idea", "idle", "image", "img", "import", "index", "info", "ini", "init",
    "ink", "inline", "input", "insert", "install", "int", "into", "ios", "iso", "item",
    "its", "javascript", "job", "join", "jpg", "json", "jump", "just", "jwt", "kadr",
    "keep", "key", "keyboard", "keys", "kill", "kind", "know", "kubernetes", "lab", "label",
    "lag", "lang", "large", "last", "launch", "launcher", "law", "layer", "layout", "left",
    "len", "less", "let", "level", "lib", "light", "limit", "line", "link", "linux",
    "list", "live", "lnk", "load", "local", "lock", "log", "login", "logs", "long",
    "look", "loop", "lot", "low", "luch", "mac", "macos", "mail", "main", "make",
    "man", "map", "margin", "mark", "mask", "match", "max", "may", "media", "memory",
    "menu", "merge", "message", "meta", "method", "middleware", "min", "mint", "mix", "mode",
    "model", "module", "more", "most", "mouse", "move", "mp3", "mp4", "msg", "music",
    "must", "muted", "name", "nav", "need", "net", "network", "new", "next", "nginx",
    "night", "nil", "node", "none", "norm", "not", "note", "notes", "now", "npm",
    "null", "number", "obj", "obsidian", "ocr", "off", "offline", "offset", "oil", "okay",
    "old", "once", "one", "only", "open", "opt", "option", "order", "org", "other",
    "our", "out", "output", "over", "overlay", "own", "pack", "page", "pair", "panel",
    "parse", "part", "pass", "paste", "patch", "path", "pause", "pay", "pdf", "pen",
    "per", "php", "pic", "pin", "ping", "pipe", "pixel", "pkg", "plan", "play",
    "playwright", "plugin", "png", "pod", "point", "pop", "port", "post", "postgresql", "power",
    "prefix", "press", "preview", "print", "pro", "process", "profile", "project", "prompt", "proxy",
    "pub", "public", "pull", "push", "put", "pwd", "python", "query", "queue", "quick",
    "quit", "ram", "range", "raw", "read", "ready", "real", "reboot", "record", "rect",
    "red", "redo", "ref", "refactoring", "refresh", "reg", "region", "reload", "rem", "remote",
    "remove", "rename", "render", "repair", "repeat", "replace", "reply", "repo", "report", "req",
    "res", "reset", "resize", "restart", "result", "retry", "return", "rev", "review", "right",
    "ring", "root", "round", "route", "row", "rpm", "rsa", "rule", "run", "rust",
    "sad", "safe", "same", "save", "saw", "say", "scale", "scan", "scope", "screen",
    "screenshot", "script", "scroll", "sea", "search", "sec", "second", "secret", "see", "select",
    "self", "send", "server", "service", "session", "set", "setting", "sha", "shadow", "shape",
    "share", "she", "sheet", "shell", "shift", "short", "shot", "show", "side",
    "sign", "signal", "simple", "single", "sit", "site", "six", "size", "skip", "sky",
    "sleep", "slot", "slow", "small", "smart", "smooth", "snap", "soft", "solid", "some",
    "son", "sort", "sound", "source", "space", "speed", "split", "sql", "src", "ssh",
    "ssl", "stack", "stage", "start", "state", "static", "status", "std", "step", "stop",
    "store", "str", "stream", "string", "struct", "style", "sub", "sudo", "sum", "sun",
    "svg", "swap", "switch", "sync", "sys", "system", "tab", "table", "tag", "take",
    "takt", "tap", "tar", "target", "task", "tax", "tcp", "tea", "team", "telegram",
    "temp", "ten", "term", "test", "text", "than", "that", "the", "their", "them",
    "theme", "then", "there", "these", "they", "thing", "think", "this", "thread", "time",
    "timer", "tip", "title", "tls", "tmp", "today", "toggle", "token", "toml", "too",
    "tool", "tools", "top", "total", "trace", "track", "trait", "tray", "tree", "trim",
    "true", "try", "tty", "two", "txt", "type", "typescript", "udp", "uid", "undo",
    "unit", "unlock", "update", "upload", "uri", "url", "usb", "usd", "use", "used",
    "user", "usr", "utc", "utf", "valid", "value", "van", "var", "vault", "ver",
    "version", "via", "video", "view", "vim", "void", "volume", "vpn", "wait", "want",
    "war", "warn", "was", "watch", "wav", "wave", "way", "web", "well", "wet",
    "what", "when", "where", "which", "while", "white", "who", "why", "width", "wifi",
    "will", "win", "window", "windows", "with", "won", "word", "work", "world", "wow",
    "wrap", "write", "wsl", "xml", "yaml", "year", "yes", "yet", "yml", "you",
    "your", "zero", "zip", "zone", "zoom",
];

pub const RU_CORE: &[&str] = &[
    "авто", "автор", "адрес", "аккаунт", "алиас", "альт", "аргус", "арке", "архив", "баг",
    "база", "байт", "без", "билд", "блок", "блюр", "блять", "больше", "браузер", "будет",
    "буду", "буфер", "бы", "было", "быстро", "быть", "вам", "вами", "вас", "ваш",
    "ваша", "ваши", "вверх", "вдруг", "вернуть", "версия", "весь", "вечер", "видео", "видно",
    "вижу", "вкладка", "влево", "вместе", "вниз", "вода", "вообще", "вопрос", "вот", "вперед",
    "вперёд", "впн", "вправо", "время", "все", "всегда", "всего", "всех", "вставить", "всё",
    "второй", "вход", "вы", "выбор", "выводить", "выдать", "вызвал", "выйти", "вырезать", "выход",
    "выше", "вышла", "вышло", "где", "гиф", "главный", "глаза", "глючит", "глянь", "говорю",
    "год", "голос", "город", "готово", "граница", "громко", "группа", "да", "давай", "давно",
    "даже", "дальше", "данные", "дата", "два", "дверь", "двойному", "дела", "делать", "дело",
    "день", "деньги", "держи", "детали", "дизайн", "диск", "для", "дня", "добавил", "добавить",
    "добавь", "добрый", "документ", "дом", "домой", "дополнительно", "дорога", "дорого", "доступ", "друг",
    "другой", "думаю", "еда", "есть", "жду", "же", "жми", "за", "забрать", "забыл",
    "завтра", "загрузить", "задача", "задачи", "задержка", "закрыл", "закрыть", "замена", "заметка", "заметки",
    "заново", "запись", "запрос", "запуск", "запустить", "затвор", "зачем", "звонок", "звук", "звучит",
    "здесь", "зеленый", "знаю", "зона", "и", "игровой", "игры", "идеи", "идет", "идея",
    "из", "иконка", "иконки", "или", "имя", "индекс", "иногда", "инста", "искать", "исправить",
    "исправь", "история", "их", "кадр", "как", "какой", "камера", "капсула", "карта", "картинка",
    "клавиатура", "клавиша", "клик", "ключ", "книга", "кнопка", "кнопки", "когда", "код", "команда",
    "компьютер", "консоль", "контакт", "копия", "короче", "который", "кофе", "красиво", "криво", "круто",
    "кстати", "кто", "куда", "ладно", "левый", "легко", "ли", "лимит", "линия", "лист",
    "лог", "логи", "логин", "луч", "лучше", "люди", "мало", "массив", "машина", "между",
    "мелкий", "меньше", "меню", "меняет", "место", "метод", "микро", "минут", "минута", "много",
    "могу", "модель", "может", "можно", "мой", "монитор", "москве", "моя", "музыка", "мы",
    "мышка", "мышь", "на", "надо", "назад", "название", "найти", "написал", "напиши", "например",
    "настройка", "настройки", "нафиг", "начал", "начало", "наш", "не", "него", "нее", "нельзя",
    "немного", "нет", "ниже", "никогда", "нифига", "ничего", "но", "новый", "норм", "нормально",
    "ноут", "ночь", "ну", "нужен", "нужна", "нужно", "облако", "область", "обнови", "обновить",
    "обратно", "объём", "обычный", "огонь", "один", "окна", "окно", "оно", "описано", "определить",
    "остальное", "отмена", "охуенно", "очень", "ошибка", "ошибки", "память", "панель", "папка", "папки",
    "параметр", "париж", "пароль", "пауза", "первый", "перевести", "перезапуск", "переключил", "переменная", "пиздец",
    "писать", "план", "плитка", "плохо", "по", "повернуть", "повтор", "погода", "под", "подключение",
    "поднять", "подряд", "подсветка", "пожалуйста", "пока", "покажи", "показать", "показывает", "поле", "полный",
    "половина", "помню", "помог", "помощь", "понял", "понятно", "попробую", "порядок", "после", "последний",
    "посмотри", "потом", "потому", "почему", "почта", "почти", "появилось", "правило", "правый", "предложи",
    "при", "привет", "приложение", "приложения", "пример", "принято", "приоритет", "пробел", "проблема", "проверить",
    "проверка", "проверь", "программа", "проект", "прокси", "просто", "простой", "простые", "против", "процесс",
    "прямо", "пуск", "путь", "работа", "работает", "работать", "раз", "разговор", "раздел", "размер",
    "рамка", "раскладка", "расширение", "редактор", "режет", "режим", "релиз", "рядом", "сайт", "сам",
    "сама", "самый", "сборка", "сборки", "свежий", "свет", "своя", "сделай", "сделал", "сделать",
    "сегодня", "сейчас", "секунд", "секунда", "сервер", "сеть", "сжать", "символ", "система", "сказал",
    "сказать", "скилл", "скорость", "скрин", "скриншот", "скрыть", "следующий", "слипает", "словарь", "слово",
    "слушай", "смог", "сможем", "смотри", "сначала", "снимок", "снова", "собрать", "сообщение", "список",
    "спокойно", "сразу", "средний", "ссылка", "стало", "старт", "старый", "стекло", "стиль", "стоит",
    "стоп", "страница", "странные", "строка", "строки", "студия", "сухой", "схема", "сцена", "сюда",
    "таблица", "таймер", "так", "также", "такой", "такт", "там", "твой", "текст", "текущий",
    "телеграм", "телефон", "тема", "теперь", "терминал", "тест", "тесты", "типа", "тихо", "то",
    "тогда", "тоже", "токен", "только", "тонкий", "тормозит", "точно", "трафик", "трей", "тут",
    "ты", "убрать", "уведомление", "удали", "удалить", "удобно", "ужасные", "уже", "улица", "уровень",
    "утро", "утром", "файл", "файлы", "фильм", "фильтр", "финал", "фокус", "фон", "формат",
    "фото", "функция", "хватит", "хорошо", "хотелось", "хочу", "хрень", "хук", "цвет", "цель",
    "цена", "центр", "чай", "час", "часто", "часть", "чат", "чек", "через", "четверть",
    "чистый", "что", "чтобы", "шаг", "шифт", "шифту", "шрифт", "шум", "щелчок", "экран",
    "элемент", "это", "этот", "я", "язык", "яркий", "ярлык",
];

pub fn is_en_word(word: &str) -> bool {
    let low = word.to_ascii_lowercase();
    EN_CORE.binary_search(&low.as_str()).is_ok()
}

pub fn is_ru_word(word: &str) -> bool {
    let low = word.to_lowercase();
    RU_CORE.binary_search(&low.as_str()).is_ok()
}

/// Checks if a Cyrillic word ends with a high-confidence Russian inflectional suffix.
pub fn has_ru_suffix(low: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "ость", "ости", "ение", "ения", "ание", "ания", "ться", "ется", "ются", "иться", "аться",
        "яться", "ится", "атся", "ятся", "ился", "ался", "овать", "евать", "ивать", "ывать",
        "ого", "ему", "ыми", "ими", "ский", "ская", "ское", "ские", "ской", "ать", "ять", "ить",
        "еть", "уть", "ыть", "ают", "яют", "ает", "яет", "ует", "юет", "ите", "ете", "аешь", "ешь",
        "ишь", "ный", "ная", "ное", "ные", "ных", "ным", "тель", "щик", "чик", "овка", "евка",
        "ство",
    ];
    let char_len = low.chars().count();
    char_len >= 5 && SUFFIXES.iter().any(|s| low.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_dictionaries_are_sorted() {
        for w in EN_CORE.windows(2) {
            assert!(w[0] < w[1], "EN_CORE unsorted: {} >= {}", w[0], w[1]);
        }
        for w in RU_CORE.windows(2) {
            assert!(w[0] < w[1], "RU_CORE unsorted: {} >= {}", w[0], w[1]);
        }
    }
}
