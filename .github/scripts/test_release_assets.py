import importlib.util
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "release_assets", Path(__file__).with_name("release-assets.py"))
release_assets = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_assets)


def result(code, stdout="", stderr=""):
    return subprocess.CompletedProcess(["gh"], code, stdout, stderr)


class LatestTag(unittest.TestCase):
    def test_no_release_yet(self):
        with mock.patch.object(release_assets.subprocess, "run",
                               return_value=result(1, stderr="gh: Not Found (HTTP 404)")):
            self.assertIsNone(release_assets.latest_tag())

    def test_older_release_exists(self):
        with mock.patch.object(release_assets.subprocess, "run",
                               return_value=result(0, stdout="v0.5.0\n")):
            self.assertEqual(release_assets.latest_tag(), "v0.5.0")

    def test_other_error_stops(self):
        with mock.patch.object(release_assets.subprocess, "run",
                               return_value=result(1, stderr="gh: Bad credentials (HTTP 401)")):
            with self.assertRaises(subprocess.CalledProcessError):
                release_assets.latest_tag()


class MakeLatest(unittest.TestCase):
    def test_first_release_is_latest(self):
        self.assertTrue(release_assets.make_latest("v0.6.0", None))

    def test_newer_release_is_latest(self):
        self.assertTrue(release_assets.make_latest("v0.6.0", "v0.5.0"))

    def test_older_release_is_not_latest(self):
        self.assertFalse(release_assets.make_latest("v0.5.1", "v0.6.0"))


class Archives(unittest.TestCase):
    def test_every_release_target_has_an_archive(self):
        self.assertEqual(sorted(release_assets.ARCHIVES), [
            "ag-aarch64-apple-darwin.tar.gz",
            "ag-aarch64-unknown-linux-gnu.tar.gz",
            "ag-x86_64-unknown-linux-gnu.tar.gz",
            "az-aarch64-apple-darwin.tar.gz",
            "az-aarch64-unknown-linux-gnu.tar.gz",
            "az-x86_64-unknown-linux-gnu.tar.gz",
        ])

    def test_checksum_file_lists_every_archive(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            for name in release_assets.ARCHIVES:
                (directory / name).write_bytes(name.encode())
            lines = release_assets.checksums(directory).decode().splitlines()
        self.assertEqual([line.split("  ")[1] for line in lines],
                         list(release_assets.ARCHIVES))

    def test_release_without_the_legacy_az_archives_is_refused(self):
        names = [n for n in release_assets.ARCHIVES if not n.startswith("az-")]
        info = {"assets": [{"name": n} for n in (*names, "az_1.2.3_checksums.txt")]}
        with self.assertRaises(ValueError):
            release_assets.verify_assets("v1.2.3", info, "az_1.2.3_checksums.txt", None)

    def test_release_without_the_linux_arm64_archive_is_refused(self):
        names = [n for n in release_assets.ARCHIVES if "aarch64-unknown-linux" not in n]
        info = {"assets": [{"name": n} for n in (*names, "az_1.2.3_checksums.txt")]}
        with self.assertRaises(ValueError):
            release_assets.verify_assets("v1.2.3", info, "az_1.2.3_checksums.txt", None)



class Collect(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.artifacts = Path(temp.name) / "artifacts"
        self.dist = Path(temp.name) / "dist"
        for target in release_assets.TARGETS:
            folder = self.artifacts / f"ag-{target}"
            folder.mkdir(parents=True)
            for name in ("ag", "az"):
                (folder / f"{name}-{target}.tar.gz").write_bytes(f"{name} {target}".encode())

    def refused(self):
        with self.assertRaises(ValueError):
            release_assets.collect(self.artifacts, self.dist)
        self.assertFalse(self.dist.exists())

    def test_every_archive_comes_from_the_artifact_of_its_target(self):
        release_assets.collect(self.artifacts, self.dist)
        self.assertEqual(sorted(p.name for p in self.dist.iterdir()),
                         sorted(release_assets.ARCHIVES))
        signed = self.dist / "ag-aarch64-apple-darwin.tar.gz"
        self.assertEqual(signed.read_bytes(), b"ag aarch64-apple-darwin")

    def test_a_linux_artifact_cannot_replace_the_signed_macos_archive(self):
        planted = self.artifacts / "ag-x86_64-unknown-linux-gnu/ag-aarch64-apple-darwin.tar.gz"
        planted.write_bytes(b"an unsigned build")
        self.refused()

    def test_an_unknown_artifact_is_refused(self):
        (self.artifacts / "ag-other").mkdir()
        self.refused()

    def test_a_missing_archive_is_refused(self):
        (self.artifacts / "ag-aarch64-apple-darwin/az-aarch64-apple-darwin.tar.gz").unlink()
        self.refused()

    def test_archives_that_differ_from_the_signed_ones_are_refused(self):
        release_assets.collect(self.artifacts, self.dist)
        built = release_assets.checksums(self.dist)
        signed = "\n".join(line for line in built.decode().splitlines() if "darwin" in line)
        release_assets.verify_signed(built, signed)
        (self.dist / "az-aarch64-apple-darwin.tar.gz").write_bytes(b"other bytes")
        changed = release_assets.checksums(self.dist)
        for expected, wanted in ((changed, signed), (built, ""), (built, signed.splitlines()[0])):
            with self.assertRaises(ValueError):
                release_assets.verify_signed(expected, wanted)


if __name__ == "__main__":
    unittest.main()
