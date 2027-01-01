"""Данные письменностей для разреза текста по письменности (Blink `ICUScriptData`,
platform/fonts/script_run_iterator.cc) из ppucd.txt и uscript.h ICU.

Blink спрашивает ICU: `uscript_getScript`, `uscript_getScriptExtensions`,
`u_getBidiPairedBracket`, `UCHAR_BIDI_PAIRED_BRACKET_TYPE`, `UCHAR_EAST_ASIAN_WIDTH`.
Здесь — те же свойства из предразобранной базы Unicode ICU (ppucd.txt): Script, Script_Extensions
(список по возрастанию номера `UScriptCode`, как его отдаёт ICU), Bidi_Paired_Bracket(_Type);
East_Asian_Width нужен Blink только для открывающих скобок (`FixScriptsByEastAsianWidth`) и
записан флагом при скобке. Для `word-break: keep-all` (Blink `ShouldKeepAfterKeepAll`,
platform/text/text_break_iterator.cc) — General_Category (L, N, M) и Line_Break=SA в пределах
BMP: Blink смотрит на единицы UTF-16, суррогаты (Cs) не буквы. Номера письменностей — `UScriptCode` из uscript.h (Blink сравнивает
их как числа).

    python3 -I crates/layout/gen/script_data.py <ppucd.txt> <uscript.h> > crates/layout/src/script_run/data.rs

Источник снимка: ICU 78.2 (Unicode 17.0) из skia-bindings-0.157.0 в реестре cargo
(`skia/third_party/externals/icu/source/data/unidata/ppucd.txt`,
`skia/third_party/externals/icu/source/common/unicode/uscript.h`).
"""
import re
import sys

# Имена констант Rust -> короткое имя письменности ISO 15924.
RUNTIME = [
    ("COMMON", "Zyyy"),
    ("INHERITED", "Zinh"),
    ("BOPOMOFO", "Bopo"),
    ("HAN", "Hani"),
    ("HIRAGANA", "Hira"),
    ("KATAKANA", "Kana"),
    ("KATAKANA_OR_HIRAGANA", "Hrkt"),
    ("LATIN", "Latn"),
    ("UNKNOWN", "Zzzz"),
]
TESTS = [
    ("ARABIC", "Arab"),
    ("BENGALI", "Beng"),
    ("HANGUL", "Hang"),
    ("MALAYALAM", "Mlym"),
    ("SYRIAC", "Syrc"),
]


def script_codes(path):
    codes = {}
    pat = re.compile(r"USCRIPT_(\w+)\s*=\s*(\d+)\s*,\s*/\*\s*([A-Z][a-z]{3})\b")
    with open(path, encoding="utf-8") as f:
        for line in f:
            m = pat.search(line)
            if m:
                codes.setdefault(m.group(3), int(m.group(2)))
    return codes


def parse_props(fields):
    props = {}
    for f in fields:
        if "=" in f:
            k, v = f.split("=", 1)
            props[k] = v
    return props


def cp_range(s):
    if ".." in s:
        a, b = s.split("..")
        return int(a, 16), int(b, 16)
    return int(s, 16), int(s, 16)


def ucd(path):
    """(начало, конец, свойства) для каждой строки cp/unassigned, по возрастанию."""
    defaults = {}
    block = {}
    out = []
    version = None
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
                defaults = parse_props(fields[2:])
            elif kind == "block":
                block = dict(defaults)
                block.update(parse_props(fields[2:]))
            elif kind in ("cp", "unassigned"):
                # cp — отличия от блока, unassigned — от значений по умолчанию.
                props = dict(block if kind == "cp" else defaults)
                props.update(parse_props(fields[2:]))
                a, b = cp_range(fields[1])
                out.append((a, b, props))
    return version, defaults, out


def main():
    version, defaults, rows = ucd(sys.argv[1])
    codes = script_codes(sys.argv[2])

    def code(name):
        if name not in codes:
            sys.exit(f"нет UScriptCode для {name}")
        return codes[name]

    unknown = code("Zzzz")
    ext_sets = [()]
    ext_index = {(): 0}
    scripts = []
    brackets = []
    keep = []
    for a, b, p in rows:
        gc = p.get("gc", "Cn")
        k = 1 if gc[0] in "LN" and p.get("lb") != "SA" else 2 if gc[0] == "M" else 0
        if k and a <= 0xFFFF:
            b2 = min(b, 0xFFFF)
            if keep and keep[-1][1] + 1 == a and keep[-1][2] == k:
                keep[-1] = (keep[-1][0], b2, k)
            else:
                keep.append((a, b2, k))
        sc = code(p["sc"])
        scx = p.get("scx", "<script>")
        ext = () if scx == "<script>" else tuple(sorted(code(s) for s in scx.split()))
        if ext == (sc,):
            ext = ()
        if ext not in ext_index:
            ext_index[ext] = len(ext_sets)
            ext_sets.append(ext)
        e = ext_index[ext]
        if sc != unknown or e != 0:
            last = scripts[-1] if scripts else None
            if last and last[1] + 1 == a and last[2] == sc and last[3] == e:
                scripts[-1] = (last[0], b, sc, e)
            else:
                scripts.append((a, b, sc, e))
        bpt = p.get("bpt", "n")
        if bpt != "n":
            if a != b:
                sys.exit(f"скобки диапазоном: {a:04X}..{b:04X}")
            pair = int(p["bpb"], 16)
            wide = p.get("ea", "N") in ("W", "F", "H")
            brackets.append((a, pair, bpt == "o", wide))
    if len(ext_sets) > 256:
        sys.exit("наборов Script_Extensions больше 256")
    if max(codes.values()) > 255:
        sys.exit("UScriptCode не помещается в u8")

    print(f"// Сгенерировано crates/layout/gen/script_data.py из ppucd.txt и uscript.h (ICU, Unicode {version}).")
    print("// Не править руками.")
    print()
    print("//! Свойства символов для [`super`]: Script, Script_Extensions, парные скобки; классы keep-all.")
    print()
    for name, short in RUNTIME:
        print(f"/// `USCRIPT_{name}` ({short}).")
        print(f"pub(crate) const {name}: u8 = {code(short)};")
    for name, short in TESTS:
        print(f"/// `USCRIPT_{name}` ({short}).")
        print("#[cfg(test)]")
        print(f"pub(crate) const {name}: u8 = {code(short)};")
    print()
    print("/// Script по диапазонам символов: (первый, последний, `UScriptCode`, номер набора в")
    print("/// [`EXTENSIONS`]; 0 — Script_Extensions = {Script}). Вне таблицы — `UNKNOWN`.")
    print(f"pub(crate) static SCRIPTS: [(u32, u32, u8, u8); {len(scripts)}] = [")
    for a, b, sc, e in scripts:
        print(f"    (0x{a:04X}, 0x{b:04X}, {sc}, {e}),")
    print("];")
    print()
    print("/// Наборы Script_Extensions по возрастанию `UScriptCode` (как `uscript_getScriptExtensions`).")
    print(f"pub(crate) static EXTENSIONS: [&[u8]; {len(ext_sets)}] = [")
    for s in ext_sets:
        print("    &[" + ", ".join(str(c) for c in s) + "],")
    print("];")
    print()
    print("/// Парные скобки (Bidi_Paired_Bracket_Type o/c): (скобка, Bidi_Paired_Bracket, открывающая,")
    print("/// East_Asian_Width ∈ {W, F, H}).")
    print(f"pub(crate) static BRACKETS: [(u32, u32, bool, bool); {len(brackets)}] = [")
    for a, pair, opening, wide in brackets:
        print(f"    (0x{a:04X}, 0x{pair:04X}, {str(opening).lower()}, {str(wide).lower()}),")
    print("];")
    print()
    print("/// Классы `word-break: keep-all` в BMP: (первый, последний, класс); 1 — General_Category L")
    print("/// или N и Line_Break не SA, 2 — General_Category M. Вне таблицы — 0.")
    print(f"pub(crate) static KEEP_ALL: [(u16, u16, u8); {len(keep)}] = [")
    for a, b, k in keep:
        print(f"    (0x{a:04X}, 0x{b:04X}, {k}),")
    print("];")


main()
