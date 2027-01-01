import io
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from untra import loader as L  # noqa: E402

T = "x86_64-unknown-linux-gnu"


class LoaderTest(unittest.TestCase):
    def test_platform(self):
        self.assertEqual(L.platform_target("Darwin", "arm64"), "aarch64-apple-darwin")
        self.assertEqual(L.platform_target("Linux", "x86_64"), T)
        self.assertEqual(L.platform_target("Linux", "aarch64"), "aarch64-unknown-linux-gnu")
        with self.assertRaises(RuntimeError):
            L.platform_target("Windows", "AMD64")

    def test_url(self):
        self.assertEqual(
            L.asset_url("1.2.3", "aarch64-apple-darwin"),
            "https://github.com/UntracedSolutions/untra/releases/download/v1.2.3/untra-v1.2.3-aarch64-apple-darwin.tar.gz",
        )

    def test_verify_and_expected(self):
        data = b"abc"
        h = L.sha256(data)
        self.assertEqual(h, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        L.verify(data, h)
        with self.assertRaises(RuntimeError):
            L.verify(data, "0" * 64)
        with self.assertRaises(RuntimeError):
            L.verify(data, None)
        with self.assertRaises(RuntimeError):
            L.expected_hashes({"version": "1", "targets": {}}, "1", T)
        with self.assertRaises(RuntimeError):
            L.expected_hashes({"version": "2", "targets": {T: {"archive": h, "binary": h}}}, "1", T)
        self.assertEqual(L.expected_hashes({"version": "1", "targets": {T: {"archive": h, "binary": h}}}, "1", T)["archive"], h)

    def _mk(self, archive=b"archive", binary=b"bin"):
        calls = []

        def fetch(url):
            calls.append(url)
            return archive

        def extract(_d, dest):
            Path(dest, "untra").write_bytes(binary)
            Path(dest, "chromium-data").mkdir()

        checksums = {"version": "9.9.9", "targets": {T: {"archive": L.sha256(b"archive"), "binary": L.sha256(b"bin")}}}
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        opts = dict(env={"UNTRA_HOME": home.name}, version="9.9.9", system="Linux", machine="x86_64",
                    fetch=fetch, extract=extract, checksums=checksums)
        return home.name, calls, opts

    def test_ok_and_cached(self):
        _, calls, opts = self._mk()
        b = L.ensure_binary(**opts)
        self.assertEqual(b.read_bytes(), b"bin")
        L.ensure_binary(**opts)
        self.assertEqual(len(calls), 1)

    def test_tampered_cache(self):
        _, _, opts = self._mk()
        b = L.ensure_binary(**opts)
        b.write_bytes(b"tampered")
        with self.assertRaises(RuntimeError):
            L.ensure_binary(**opts)

    def test_bad_archive_hash(self):
        home, _, opts = self._mk(archive=b"evil")
        opts["extract"] = lambda *_: self.fail("не должен распаковывать")
        with self.assertRaises(RuntimeError):
            L.ensure_binary(**opts)
        self.assertFalse((Path(home) / "9.9.9" / "untra").exists())

    def test_bad_binary_hash(self):
        home, _, opts = self._mk(binary=b"other")
        with self.assertRaises(RuntimeError):
            L.ensure_binary(**opts)
        self.assertFalse((Path(home) / "9.9.9" / "untra").exists())

    def test_no_hashes_before_network(self):
        _, calls, opts = self._mk()
        opts["checksums"] = {"version": "9.9.9", "targets": {}}
        with self.assertRaises(RuntimeError):
            L.ensure_binary(**opts)
        self.assertEqual(calls, [])

    def test_missing_data_is_fetched_again(self):
        _, calls, opts = self._mk()
        b = L.ensure_binary(**opts)
        (b.parent / "chromium-data").rmdir()
        L.ensure_binary(**opts)
        self.assertEqual(len(calls), 2)
        self.assertTrue((b.parent / "chromium-data").is_dir())

    def test_archive_without_data(self):
        home, _, opts = self._mk()
        opts["extract"] = lambda _d, dest: Path(dest, "untra").write_bytes(b"bin")
        with self.assertRaises(RuntimeError):
            L.ensure_binary(**opts)
        self.assertFalse((Path(home) / "9.9.9" / "untra").exists())

    def test_extract_only_untra_and_data(self):
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as t:
            for name, data in (("evil", b"x"), ("chromium-data/../evil2", b"x"), ("chromium-data/a/b.css", b"c"), ("untra", b"bin")):
                ti = tarfile.TarInfo(name)
                ti.size = len(data)
                t.addfile(ti, io.BytesIO(data))
        with tempfile.TemporaryDirectory() as d:
            L._extract(buf.getvalue(), d)
            files = sorted(p.relative_to(d).as_posix() for p in Path(d).rglob("*") if p.is_file())
            self.assertEqual(files, ["chromium-data/a/b.css", "untra"])


if __name__ == "__main__":
    unittest.main()
