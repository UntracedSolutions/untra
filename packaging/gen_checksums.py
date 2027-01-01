#!/usr/bin/env python3
"""Скрипт релиза: хеши архивов и бинарников -> checksums.json пакетов npm и pypi.

Использование: gen_checksums.py <версия> <каталог с untra-v<версия>-<target>.tar.gz> [target ...]

Без списка целей нужны все четыре; список — для локальной проверки (загрузчик откажет на отсутствующих целях).
"""
import hashlib
import json
import sys
import tarfile
from pathlib import Path

TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"]


def main(argv):
    version, d = argv[1], Path(argv[2])
    unknown = [t for t in argv[3:] if t not in TARGETS]
    if unknown:
        sys.exit(f"неизвестные цели: {unknown}")
    targets = {}
    for t in argv[3:] or TARGETS:
        archive = (d / f"untra-v{version}-{t}.tar.gz").read_bytes()
        with tarfile.open(fileobj=__import__("io").BytesIO(archive), mode="r:gz") as tar:
            m = next(m for m in tar.getmembers() if m.isfile() and m.name in ("untra", "./untra"))
            binary = tar.extractfile(m).read()
        targets[t] = {"archive": hashlib.sha256(archive).hexdigest(), "binary": hashlib.sha256(binary).hexdigest()}
    out = json.dumps({"version": version, "targets": targets}, indent=2) + "\n"
    root = Path(__file__).parent
    for p in (root / "npm" / "checksums.json", root / "pypi" / "untra" / "checksums.json"):
        p.write_text(out)


if __name__ == "__main__":
    main(sys.argv)
