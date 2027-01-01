"""Таблицы запасных шрифтов Windows по письменности (Blink win/font_fallback_win.cc) и Script
символов (ICU `uscript_getScript`) для crates/gfx/src/win_script_data.rs.

Из font_fallback_win.cc берутся как есть: массивы `k<Script>Fonts` и соответствие
`kScriptToFontFamilies` из `InitializeScriptFontMap`, `kEmojiFonts` из `AvailableColorEmojiFont`
и `AvailableMonoEmojiFont`, `kMathFonts` из `FirstAvailableMathFont`. Script по символам —
из ppucd.txt (свойство sc), номера — из uscript.h ICU.

    python3 -I crates/gfx/gen/win_script_data.py <font_fallback_win.cc> <ppucd.txt> <uscript.h> > crates/gfx/src/win_script_data.rs

Источники: Chromium 157.0.8103.78 (`third_party/blink/renderer/platform/fonts/win/font_fallback_win.cc`);
ICU 78.2 (Unicode 17.0) из skia-bindings-0.157.0 в реестре cargo (`skia/third_party/externals/icu/source/
data/unidata/ppucd.txt`, `.../common/unicode/uscript.h`).
"""
import re
import sys

# Письменности, которые нужны коду gfx по имени (`USCRIPT_<имя>`).
NAMED = [
    "COMMON", "INHERITED", "ARABIC", "ARMENIAN", "DEVANAGARI", "GEORGIAN", "GOTHIC", "GREEK",
    "HAN", "HANGUL", "HEBREW", "KANNADA", "KATAKANA_OR_HIRAGANA", "SIMPLIFIED_HAN", "THAI", "TRADITIONAL_HAN",
]


def script_codes(path):
    by_name, by_short = {}, {}
    pat = re.compile(r"USCRIPT_(\w+)\s*=\s*(\d+)\s*,\s*/\*\s*([A-Z][a-z]{3})\b")
    with open(path, encoding="utf-8") as f:
        for line in f:
            m = pat.search(line)
            if m:
                by_name.setdefault(m.group(1), int(m.group(2)))
                by_short.setdefault(m.group(3), int(m.group(2)))
    return by_name, by_short


def strings(body):
    return re.findall(r'"([^"]*)"', body)


def function_body(src, header):
    i = src.index(header)
    return src[i:src.index("\n}\n", i)]


def font_arrays(src):
    body = function_body(src, "void InitializeScriptFontMap(")
    arrays = {}
    for m in re.finditer(r"static const char\* const (k\w+)\[\]\s*=\s*\{(.*?)\};", body, re.S):
        arrays[m.group(1)] = strings(m.group(2))
    pairs = re.findall(r"\{USCRIPT_(\w+),\s*(k\w+)\}", body)
    return arrays, pairs


def single_array(src, header, name):
    body = function_body(src, header)
    m = re.search(name + r"\[\]\s*=\s*\{(.*?)\};", body, re.S)
    return strings(m.group(1))


def ucd_scripts(path):
    """Script каждого символа: `defaults` на весь диапазон, `block` — свойства блока, `cp` и
    `unassigned` — своим диапазонам; позднее перекрывает раннее. Возвращает (версия, [(Script, Emoji)])."""
    defaults, block, version = {}, {}, None
    cur = [("Zzzz", False)] * 0x110000

    def props(fields):
        out = {}
        for f in fields:
            if "=" in f:
                k, v = f.split("=", 1)
                out[k] = v
            elif f == "Emoji":
                out["Emoji"] = "Y"
            elif f == "-Emoji":
                out["Emoji"] = "N"
        return out

    def rng(s):
        a, _, b = s.partition("..")
        return int(a, 16), int(b or a, 16)

    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            fields = line.split(";")
            kind = fields[0]
            if kind == "ucd":
                version = fields[1]
            elif kind == "defaults":
                defaults = props(fields[2:])
                a, b = rng(fields[1])
                cur[a:b + 1] = [(defaults["sc"], defaults.get("Emoji") == "Y")] * (b - a + 1)
            elif kind in ("block", "cp", "unassigned"):
                base = defaults if kind == "unassigned" else block if kind == "cp" else defaults
                p = {**base, **props(fields[2:])}
                if kind == "block":
                    block = p
                a, b = rng(fields[1])
                cur[a:b + 1] = [(p["sc"], p.get("Emoji") == "Y")] * (b - a + 1)
    return version, cur


def main():
    src = open(sys.argv[1], encoding="utf-8").read()
    names, shorts = script_codes(sys.argv[3])
    version, rows = ucd_scripts(sys.argv[2])
    arrays, pairs = font_arrays(src)
    families, label = {}, {}
    for script, arr in pairs:
        families[names[script]] = arrays[arr]
        label[names[script]] = script
    if len(families) != len(pairs):
        sys.exit("письменность повторяется в kScriptToFontFamilies")
    unknown = shorts["Zzzz"]
    ranges = []
    emoji = []
    for u, (sc, em) in enumerate(rows):
        if em:
            if emoji and emoji[-1][1] + 1 == u:
                emoji[-1] = (emoji[-1][0], u)
            else:
                emoji.append((u, u))
        code = shorts[sc]
        if code == unknown:
            continue
        if ranges and ranges[-1][1] + 1 == u and ranges[-1][2] == code:
            ranges[-1] = (ranges[-1][0], u, code)
        else:
            ranges.append((u, u, code))
    if max(shorts.values()) > 255:
        sys.exit("UScriptCode не помещается в u8")

    def arr(items):
        return "&[" + ", ".join('"' + s + '"' for s in items) + "]"

    out = []
    lic = re.match(r"/\*(.*?)\*/", src, re.S).group(1)
    for line in lic.strip("\n").split("\n"):
        line = line.lstrip(" ")
        line = line[1:] if line.startswith("*") else line
        out.append(("//" + line).rstrip())
    out.append("")
    out.append(f"// Сгенерировано crates/gfx/gen/win_script_data.py из font_fallback_win.cc (Chromium 157), ppucd.txt и uscript.h (ICU, Unicode {version}).")
    out.append("// Не править руками.")
    out.append("")
    out.append("//! Таблицы запасных шрифтов Windows по письменности и Script символов (см. `winfamily`).")
    out.append("")
    for n in NAMED:
        out.append(f"/// `USCRIPT_{n}`.")
        out.append(f"pub(crate) const {n}: u8 = {names[n]};")
    out.append("")
    out.append("/// `kEmojiFonts` из `AvailableColorEmojiFont` (font_fallback_win.cc): цветной эмодзи.")
    out.append(f"pub(crate) const COLOR_EMOJI_FONTS: &[&str] = {arr(single_array(src, 'const char* AvailableColorEmojiFont(', 'kEmojiFonts'))};")
    out.append("/// `kEmojiFonts` из `AvailableMonoEmojiFont`: текстовое представление эмодзи.")
    out.append(f"pub(crate) const MONO_EMOJI_FONTS: &[&str] = {arr(single_array(src, 'const char* AvailableMonoEmojiFont(', 'kEmojiFonts'))};")
    out.append("/// `kMathFonts` из `FirstAvailableMathFont`.")
    out.append(f"pub(crate) const MATH_FONTS: &[&str] = {arr(single_array(src, 'const char* FirstAvailableMathFont(', 'kMathFonts'))};")
    out.append("")
    out.append("/// `kScriptToFontFamilies` (`InitializeScriptFontMap`): кандидаты по `UScriptCode` по возрастанию")
    out.append("/// кода; порядок кандидатов — как в Blink.")
    out.append(f"pub(crate) static SCRIPT_FAMILIES: [(u8, &[&str]); {len(families)}] = [")
    for code in sorted(families):
        out.append(f"    ({code}, {arr(families[code])}), // USCRIPT_{label[code]}")
    out.append("];")
    out.append("")
    out.append("/// Script по диапазонам символов: (первый, последний, `UScriptCode`). Вне таблицы — Unknown.")
    out.append(f"pub(crate) static SCRIPTS: [(u32, u32, u8); {len(ranges)}] = [")
    for a, b, code in ranges:
        out.append(f"    (0x{a:04X}, 0x{b:04X}, {code}),")
    out.append("];")
    out.append("")
    out.append("/// Свойство Emoji (`u_hasBinaryProperty(UCHAR_EMOJI)`, `unicode::IsEmoji`, character_emoji.cc:319) по диапазонам.")
    out.append(f"pub(crate) static EMOJI: [(u32, u32); {len(emoji)}] = [")
    for a, b in emoji:
        out.append(f"    (0x{a:04X}, 0x{b:04X}),")
    out.append("];")
    print("\n".join(out))


main()
