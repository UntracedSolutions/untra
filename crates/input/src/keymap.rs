/// Нажатие клавиши раскладки US QWERTY, дающее символ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyStroke {
    pub key: String,
    /// Физическая клавиша; пусто для символов вне раскладки (набор через IME/вставку).
    pub code: &'static str,
    pub shift: bool,
}

const LETTERS: [&str; 26] = [
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL",
    "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX",
    "KeyY", "KeyZ",
];
const DIGITS: [&str; 10] = [
    "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8",
    "Digit9",
];
const SHIFTED_DIGITS: &str = ")!@#$%^&*(";

fn punct(c: char) -> Option<(&'static str, bool)> {
    Some(match c {
        '`' => ("Backquote", false),
        '~' => ("Backquote", true),
        '-' => ("Minus", false),
        '_' => ("Minus", true),
        '=' => ("Equal", false),
        '+' => ("Equal", true),
        '[' => ("BracketLeft", false),
        '{' => ("BracketLeft", true),
        ']' => ("BracketRight", false),
        '}' => ("BracketRight", true),
        '\\' => ("Backslash", false),
        '|' => ("Backslash", true),
        ';' => ("Semicolon", false),
        ':' => ("Semicolon", true),
        '\'' => ("Quote", false),
        '"' => ("Quote", true),
        ',' => ("Comma", false),
        '<' => ("Comma", true),
        '.' => ("Period", false),
        '>' => ("Period", true),
        '/' => ("Slash", false),
        '?' => ("Slash", true),
        _ => return None,
    })
}

/// Клавиша для символа: `\n` — Enter, `\t` — Tab. Вне ASCII: `code` пуст.
pub fn stroke_for(c: char) -> KeyStroke {
    let mk = |code, shift| KeyStroke {
        key: c.to_string(),
        code,
        shift,
    };
    match c {
        'a'..='z' => mk(LETTERS[(c as u8 - b'a') as usize], false),
        'A'..='Z' => mk(LETTERS[(c as u8 - b'A') as usize], true),
        '0'..='9' => mk(DIGITS[(c as u8 - b'0') as usize], false),
        ' ' => mk("Space", false),
        '\n' => KeyStroke {
            key: "Enter".into(),
            code: "Enter",
            shift: false,
        },
        '\t' => KeyStroke {
            key: "Tab".into(),
            code: "Tab",
            shift: false,
        },
        _ => {
            if let Some(i) = SHIFTED_DIGITS.find(c) {
                mk(DIGITS[i], true)
            } else if let Some((code, shift)) = punct(c) {
                mk(code, shift)
            } else {
                mk("", false)
            }
        }
    }
}

/// Левая ли рука нажимает клавишу.
pub(crate) fn left_hand(code: &str) -> bool {
    matches!(
        code,
        "KeyQ"
            | "KeyW"
            | "KeyE"
            | "KeyR"
            | "KeyT"
            | "KeyA"
            | "KeyS"
            | "KeyD"
            | "KeyF"
            | "KeyG"
            | "KeyZ"
            | "KeyX"
            | "KeyC"
            | "KeyV"
            | "KeyB"
            | "Digit1"
            | "Digit2"
            | "Digit3"
            | "Digit4"
            | "Digit5"
            | "Backquote"
            | "Tab"
    )
}

/// Соседние буквы раскладки (для опечаток).
pub(crate) fn neighbors(c: char) -> &'static [char] {
    match c {
        'q' => &['w', 'a'],
        'w' => &['q', 'e', 's'],
        'e' => &['w', 'r', 'd'],
        'r' => &['e', 't', 'f'],
        't' => &['r', 'y', 'g'],
        'y' => &['t', 'u', 'h'],
        'u' => &['y', 'i', 'j'],
        'i' => &['u', 'o', 'k'],
        'o' => &['i', 'p', 'l'],
        'p' => &['o', 'l'],
        'a' => &['q', 's', 'z'],
        's' => &['a', 'd', 'w', 'x'],
        'd' => &['s', 'f', 'e', 'c'],
        'f' => &['d', 'g', 'r', 'v'],
        'g' => &['f', 'h', 't', 'b'],
        'h' => &['g', 'j', 'y', 'n'],
        'j' => &['h', 'k', 'u', 'm'],
        'k' => &['j', 'l', 'i'],
        'l' => &['k', 'o', 'p'],
        'z' => &['a', 'x'],
        'x' => &['z', 'c', 's'],
        'c' => &['x', 'v', 'd'],
        'v' => &['c', 'b', 'f'],
        'b' => &['v', 'n', 'g'],
        'n' => &['b', 'm', 'h'],
        'm' => &['n', 'j'],
        _ => &[],
    }
}
