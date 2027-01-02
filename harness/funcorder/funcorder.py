#!/usr/bin/env python3
"""Порядок функций старта для линковки (ADR 156): снимает crates/cli/order-linux-x64.txt.

funcorder.py <бинарник untra с символами> <куда писать список>

Точка останова на входе каждой функции из .symtab; сработавшая снимается, имя пишется в порядке первого
вызова. Сценарии — запуск на пустой и на простой странице; второй дописывает только новые функции.
Только Linux x86-64.
"""
import ctypes
import os
import re
import signal
import struct
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
TRACEME, CONT, GETREGS, SETREGS, SETOPTIONS = 0, 7, 12, 13, 0x4200
EVENT_EXEC = 4
# FORK | VFORK | CLONE | EXEC | EXITKILL
OPTIONS = 0x2 | 0x4 | 0x8 | 0x10 | 0x100000
WALL = 0x40000000
RIP = 16 * 8
INT3 = b"\xcc"
HEADER = "# Функции старта в порядке первого вызова (ADR 156). Снимает harness/funcorder/funcorder.py, руками не править.\n"

libc = ctypes.CDLL(None, use_errno=True)
libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]
libc.ptrace.restype = ctypes.c_long


def ptrace(req, pid, addr=None, data=None):
    if libc.ptrace(req, pid, addr, data) == -1:
        e = ctypes.get_errno()
        raise OSError(e, f"ptrace {req}: {os.strerror(e)}")


def normalize(name):
    """Имя без того, что меняется между сборками. То же правило — normalize() в crates/cli/func_names.rs."""
    name = re.sub(r"\.llvm\.\d+$", "", name)
    if name.startswith("_R"):
        name = re.sub(r"Cs[0-9A-Za-z]*_(?=\d)", "C", name)
    return name


def functions(path):
    """Адрес → имена функций Rust и C++ из .text по .symtab (у свёрнутых ICF имён несколько)."""
    with open(path, "rb") as f:
        b = f.read()
    if b[:6] != b"\x7fELF\x02\x01":
        sys.exit(f"{path}: не ELF64")
    shoff, = struct.unpack_from("<Q", b, 40)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", b, 58)
    secs = [struct.unpack_from("<IIQQQQIIQQ", b, shoff + i * shentsize) for i in range(shnum)]

    def text(off):
        return b[off:b.index(b"\0", off)].decode("utf-8", "replace")

    code = {i for i, s in enumerate(secs) if text(secs[shstrndx][4] + s[0]) == ".text"}
    out = {}
    for s in secs:
        if s[1] != 2:  # SHT_SYMTAB
            continue
        names = secs[s[6]][4]
        for at in range(s[4], s[4] + s[5], 24):
            name, info, _, shndx, value, size = struct.unpack_from("<IBBHQQ", b, at)
            if info & 15 != 2 or not size or shndx not in code:
                continue
            n = text(names + name)
            if n.startswith(("_R", "_Z")):
                out.setdefault(value, []).append(n)
    if not out:
        sys.exit(f"{path}: нет символов функций (бинарник без strip?)")
    return out


def load_base(pid, path):
    with open(f"/proc/{pid}/maps") as f:
        for line in f:
            p = line.split(None, 5)
            if len(p) == 6 and p[5].strip() == path and int(p[2], 16) == 0:
                return int(p[0].split("-")[0], 16)
    sys.exit(f"{path}: не найден в карте памяти процесса")


def arm(pid, base, addrs):
    """Ставит точки останова; возвращает исходные байты."""
    lo, hi = min(addrs), max(addrs) + 1
    with open(f"/proc/{pid}/mem", "r+b", buffering=0) as mem:
        mem.seek(base + lo)
        old = b""
        while len(old) < hi - lo:
            old += mem.read(hi - lo - len(old))
        new = bytearray(old)
        for a in addrs:
            new[a - lo] = 0xCC
        mem.seek(base + lo)
        done = 0
        while done < len(new):
            done += mem.write(new[done:])
    return {base + a: old[a - lo:a - lo + 1] for a in addrs}


def trace(path, args, addrs):
    """Адреса функций в порядке первого вызова за один запуск `path args`."""
    env = dict(os.environ)
    env.pop("UNTRA_FONTS_DIR", None)
    root = os.fork()
    if root == 0:
        null = os.open(os.devnull, os.O_WRONLY)
        os.dup2(null, 1)
        libc.ptrace(TRACEME, 0, None, None)
        os.kill(os.getpid(), signal.SIGSTOP)
        os.execve(path, [path, *args], env)
    os.waitpid(root, 0)
    ptrace(SETOPTIONS, root, None, OPTIONS)
    ptrace(CONT, root)
    base, orig, order, code = None, {}, {}, None
    regs = ctypes.create_string_buffer(27 * 8)
    while code is None:
        pid, st = os.waitpid(-1, WALL)
        if os.WIFEXITED(st) or os.WIFSIGNALED(st):
            if pid == root:
                code = st
            continue
        sig, event = os.WSTOPSIG(st), st >> 16
        if sig == signal.SIGTRAP and event:
            if event == EVENT_EXEC and pid == root and base is None:
                base = load_base(pid, path)
                orig = arm(pid, base, addrs)
            sig = 0
        elif sig == signal.SIGTRAP:
            ptrace(GETREGS, pid, None, ctypes.cast(regs, ctypes.c_void_p))
            at = struct.unpack_from("<Q", regs, RIP)[0] - 1
            if at in orig:
                # Второй поток мог дойти до той же точки до её снятия: байт пишется ещё раз.
                with open(f"/proc/{pid}/mem", "r+b", buffering=0) as mem:
                    mem.seek(at)
                    mem.write(orig[at])
                struct.pack_into("<Q", regs, RIP, at)
                ptrace(SETREGS, pid, None, ctypes.cast(regs, ctypes.c_void_p))
                order.setdefault(at - base)
                sig = 0
        elif sig == signal.SIGSTOP:
            sig = 0  # первая остановка нового потока
        try:
            ptrace(CONT, pid, None, sig)
        except ProcessLookupError:
            pass
    if code != 0:
        sys.exit(f"{path} {' '.join(args)}: код {code}")
    return list(order)


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    path, dest = os.path.realpath(sys.argv[1]), sys.argv[2]
    funcs = functions(path)
    order = {}
    with tempfile.TemporaryDirectory() as tmp:
        empty = os.path.join(tmp, "empty.html")
        with open(empty, "w") as f:
            f.write("<!DOCTYPE html><title>empty</title>")
        for page in (empty, os.path.join(HERE, "simple.html")):
            seen = trace(path, ["run", page], list(funcs))
            fresh = [a for a in seen if a not in order]
            order.update(dict.fromkeys(fresh))
            print(f"{os.path.basename(page)}: функций {len(seen)}, новых {len(fresh)}")
    names = dict.fromkeys(normalize(n) for a in order for n in sorted(funcs[a]))
    with open(dest, "w") as f:
        f.write(HEADER)
        f.writelines(n + "\n" for n in names)
    print(f"{dest}: имён {len(names)}")


if __name__ == "__main__":
    main()
