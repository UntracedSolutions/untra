#!/usr/bin/env python3
"""Таблицы идентификаторов путей ключей IndexedDB (Blink `idb_key_path.cc`) из UnicodeData.txt.

Blink проверяет единицы UTF-16 (`unicode::Category(UChar)`): только BMP, суррогаты — `Cs`.
Начало — L* и Nl; продолжение — ещё Mn, Mc, Nd, Pc.

    python3 -I crates/web/gen/idb_ident_tables.py <UnicodeData.txt> > crates/web/src/idb/ident_tables.rs

Источник снимка: ICU 78.2 (Unicode 17.0) из skia-bindings-0.157.0 в реестре cargo
(`skia/third_party/externals/icu/source/data/unidata/UnicodeData.txt`).
"""
import sys

START = {"Lu", "Ll", "Lt", "Lm", "Lo", "Nl"}
PART = START | {"Mn", "Mc", "Nd", "Pc"}


def categories(path):
    cat = {}
    first = None
    with open(path, encoding="utf-8") as f:
        for line in f:
            fields = line.split(";")
            cp, name, gc = int(fields[0], 16), fields[1], fields[2]
            if name.endswith(", First>"):
                first = cp
                continue
            if name.endswith(", Last>"):
                for c in range(first, cp + 1):
                    cat[c] = gc
                first = None
                continue
            cat[cp] = gc
    return cat


def ranges(cat, wanted):
    out = []
    for c in range(0x10000):
        if cat.get(c, "Cn") in wanted:
            if out and out[-1][1] == c - 1:
                out[-1][1] = c
            else:
                out.append([c, c])
    return out


def emit(name, doc, rs):
    print(f"/// {doc}")
    print(f"pub(super) const {name}: [(u16, u16); {len(rs)}] = [")
    for i in range(0, len(rs), 6):
        print("    " + " ".join(f"(0x{a:04X}, 0x{b:04X})," for a, b in rs[i:i + 6]))
    print("];")


def main():
    cat = categories(sys.argv[1])
    print("// Сгенерировано crates/web/gen/idb_ident_tables.py из UnicodeData.txt (Unicode 17.0). Не править руками.")
    print()
    emit("ID_START", "BMP: общие категории Lu, Ll, Lt, Lm, Lo, Nl.", ranges(cat, START))
    print()
    emit("ID_PART", "BMP: ID_START и Mn, Mc, Nd, Pc.", ranges(cat, PART))


main()
