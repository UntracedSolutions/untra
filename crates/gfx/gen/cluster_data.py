"""Свойства Unicode, по которым HarfBuzz сливает символы в кластеры графем
(`hb_set_unicode_props`, hb-ot-shape.cc), и Default_Ignorable_Code_Point из BMP
(`Character::TreatAsZeroWidthSpace` Blink) для crates/gfx/src/cluster_data.rs.

    python3 -I crates/gfx/gen/cluster_data.py <ppucd.txt> > crates/gfx/src/cluster_data.rs

Источник: ICU 78.2 (Unicode 17.0) из skia-bindings-0.157.0 в реестре cargo
(`skia/third_party/externals/icu/source/data/unidata/ppucd.txt`).
"""
import sys

BINARY = ("ExtPict", "DI")


def ucd(path):
    """(gc, ExtPict, DI) каждого символа. Позднее перекрывает раннее: `defaults` — на свой диапазон,
    `block` — свойства блока, `cp` и `unassigned` — своим диапазонам."""
    defaults, block, version = {}, {}, None
    cur = [("Cn", False, False)] * 0x110000

    def props(fields):
        out = {}
        for f in fields:
            if "=" in f:
                k, v = f.split("=", 1)
                out[k] = v
            elif f.lstrip("-") in BINARY:
                out[f.lstrip("-")] = not f.startswith("-")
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
                p, (a, b) = defaults, rng(fields[1])
            elif kind in ("block", "cp", "unassigned"):
                base = block if kind == "cp" else defaults
                p, (a, b) = {**base, **props(fields[2:])}, rng(fields[1])
                if kind == "block":
                    block = p
            if kind in ("defaults", "block", "cp", "unassigned"):
                cur[a:b + 1] = [(p.get("gc", "Cn"), p.get("ExtPict", False), p.get("DI", False))] * (b - a + 1)
    return version, cur


def ranges(rows, keep):
    out = []
    for u, row in enumerate(rows):
        if not keep(row):
            continue
        if out and out[-1][1] + 1 == u:
            out[-1] = (out[-1][0], u)
        else:
            out.append((u, u))
    return out


def main():
    version, rows = ucd(sys.argv[1])
    tables = [
        ("MARKS", "Общая категория Mn, Mc, Me.", ranges(rows, lambda r: r[0] in ("Mn", "Mc", "Me"))),
        ("PICTOGRAPHIC", "Extended_Pictographic.", ranges(rows, lambda r: r[1])),
        ("IGNORABLE", "Default_Ignorable_Code_Point из BMP.", ranges(rows[:0x10000], lambda r: r[2])),
    ]
    out = [
        f"// Сгенерировано crates/gfx/gen/cluster_data.py из ppucd.txt (ICU, Unicode {version}).",
        "// Не править руками.",
        "",
        "//! Свойства Unicode для интервалов между кластерами (см. `spacing`): диапазоны (первый, последний).",
    ]
    for name, doc, items in tables:
        out += ["", f"/// {doc}", f"pub(crate) static {name}: [(u32, u32); {len(items)}] = ["]
        out += [f"    (0x{a:04X}, 0x{b:04X})," for a, b in items]
        out.append("];")
    print("\n".join(out))


main()
