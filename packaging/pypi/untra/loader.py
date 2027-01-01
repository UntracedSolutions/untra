"""Загрузчик бинарника untra: выбор платформы, скачивание из релиза, проверка sha256.

Сеть — только при первом запуске (ленивая загрузка), без шагов установки.
"""
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

VERSION = "0.1.0"
# Таблицы агента, которые бинарник читает с диска рядом с собой (ADR 040 п. 1).
DATA_DIR = "chromium-data"
DEFAULT_BASE = "https://github.com/UntracedSolutions/untra/releases/download"

TARGETS = {
    ("darwin", "arm64"): "aarch64-apple-darwin",
    ("darwin", "x86_64"): "x86_64-apple-darwin",
    ("linux", "aarch64"): "aarch64-unknown-linux-gnu",
    ("linux", "arm64"): "aarch64-unknown-linux-gnu",
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("linux", "amd64"): "x86_64-unknown-linux-gnu",
}


def platform_target(system, machine):
    target = TARGETS.get((system.lower(), machine.lower()))
    if target is None:
        raise RuntimeError(f"untra: платформа {system}-{machine} не поддержана")
    return target


def asset_name(version, target):
    return f"untra-v{version}-{target}.tar.gz"


def asset_url(version, target, base=DEFAULT_BASE):
    return f"{base.rstrip('/')}/v{version}/{asset_name(version, target)}"


def load_checksums():
    """Хеши зашиты в пакет при выпуске (checksums.json, packaging/gen_checksums.py); с зеркала не берутся."""
    return json.loads((Path(__file__).parent / "checksums.json").read_text("utf-8"))


_HEX = re.compile(r"^[0-9a-f]{64}$")


def expected_hashes(checksums, version, target):
    e = (checksums.get("targets") or {}).get(target) if checksums.get("version") == version else None
    if not e or not _HEX.match(e.get("archive") or "") or not _HEX.match(e.get("binary") or ""):
        raise RuntimeError(f"untra: в пакете нет хешей для {target} версии {version}")
    return e


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def verify(data, expected):
    actual = sha256(data)
    if not expected or actual != expected.lower():
        raise RuntimeError(f"untra: sha256 не совпал (ожидалось {expected}, получено {actual})")


def cache_dir(version, env=None):
    env = os.environ if env is None else env
    root = env.get("UNTRA_HOME")
    if not root:
        root = os.path.join(env.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache"), "untra")
    return Path(root) / version


def _get(url):
    req = urllib.request.Request(url, headers={"User-Agent": "untra-pypi-loader"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return r.read()


def _extract(data, dest):
    """Извлекаются только файл untra и файлы каталога chromium-data; прочие записи архива игнорируются."""
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tar:
        for m in tar.getmembers():
            name = m.name[2:] if m.name.startswith("./") else m.name
            parts = name.split("/")
            if not m.isfile() or not (name == "untra" or parts[0] == DATA_DIR and ".." not in parts):
                continue
            path = Path(dest, *parts)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(tar.extractfile(m).read())
    if not Path(dest, "untra").exists():
        raise RuntimeError("untra: в архиве нет файла untra")


def ensure_binary(env=None, version=VERSION, system=None, machine=None, fetch=_get, extract=_extract, checksums=None):
    """Путь к бинарнику; хеш бинарника из кэша сверяется при каждом запуске."""
    import platform

    env = os.environ if env is None else env
    target = platform_target(system or platform.system(), machine or platform.machine())
    expected = expected_hashes(load_checksums() if checksums is None else checksums, version, target)
    d = cache_dir(version, env)
    binary = d / "untra"
    data = d / DATA_DIR
    if binary.exists() and data.exists():
        verify(binary.read_bytes(), expected["binary"])
        return binary
    base = env.get("UNTRA_DOWNLOAD_BASE") or DEFAULT_BASE
    archive = fetch(asset_url(version, target, base))
    verify(archive, expected["archive"])
    d.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=d) as tmp:
        extract(archive, tmp)
        extracted = Path(tmp, "untra")
        if not extracted.exists():
            raise RuntimeError("untra: в архиве нет файла untra")
        verify(extracted.read_bytes(), expected["binary"])
        if not Path(tmp, DATA_DIR).exists():
            raise RuntimeError(f"untra: в архиве нет каталога {DATA_DIR}")
        extracted.chmod(0o755)
        # Данные — раньше бинарника: его наличие означает законченную установку.
        if not data.exists():
            os.replace(Path(tmp, DATA_DIR), data)
        os.replace(extracted, binary)
    return binary


def main():
    try:
        binary = ensure_binary()
    except Exception as e:  # noqa: BLE001
        print(e, file=sys.stderr)
        return 1
    return subprocess.call([str(binary), *sys.argv[1:]])


if __name__ == "__main__":
    sys.exit(main())
