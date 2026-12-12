"""tools/docker/check-image-bundle.py (#1865): a published image's /opt/orrery must be exactly
its release's signed bundle. No Docker: a stub `docker` serves `create`, `cp` and `rm` from a
directory that stands in for the image's file system."""
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import tarfile
import tempfile
import unittest
from unittest.mock import patch

REPO = Path(__file__).resolve().parents[2]
VERSION = "0.10.0"

spec = importlib.util.spec_from_file_location("check_image_bundle", REPO / "tools" / "docker" / "check-image-bundle.py")
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

# `docker cp CONTAINER:PATH -` writes PATH as a tar whose top entry is PATH's last component.
STUB = """#!/usr/bin/env python3
import io, os, sys, tarfile
root = os.environ["FAKE_IMAGE_ROOT"]
args = sys.argv[1:]
if args[0] == "create":
    print("c0ffee")
elif args[0] == "rm":
    pass
elif args[0] == "cp":
    path = args[1].split(":", 1)[1]
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as tar:
        tar.add(root + path, arcname=os.path.basename(path))
    sys.stdout.buffer.write(buffer.getvalue())
"""


def sha256(data):
    return hashlib.sha256(data).hexdigest()


class CheckImageBundle(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.files = {"orrery-daemon.mjs": b"daemon", "runtime/bin/node": b"node", "workflows/a.yaml": b"a"}
        self.bundles = self.tmp / "bundles"
        self.bundles.mkdir()
        stem = f"orrery-server-{VERSION}-linux-arm64"
        archive = io.BytesIO()
        with tarfile.open(fileobj=archive, mode="w:xz") as tar:
            for name, data in self.files.items():
                info = tarfile.TarInfo(f"{stem}/{name}")
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        (self.bundles / f"{stem}.tar.xz").write_bytes(archive.getvalue())
        manifest = json.dumps({"version": VERSION, "platform": "linux-arm64", "root": stem,
                               "archive": {"sha256": sha256(archive.getvalue())}}).encode()
        (self.bundles / f"{stem}.manifest.json").write_bytes(manifest)
        self.image = self.tmp / "image"
        for name, data in self.files.items():
            path = self.image / "opt" / "orrery" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        self.record = {"manifestSha256": sha256(manifest), "trust": "signed", "version": VERSION,
                       "platform": "linux-arm64"}
        self.write_record()
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        (bin_dir / "docker").write_text(STUB)
        (bin_dir / "docker").chmod(0o755)
        env = patch.dict(os.environ, {"PATH": f"{bin_dir}:{os.environ['PATH']}", "FAKE_IMAGE_ROOT": str(self.image)})
        env.start()
        self.addCleanup(env.stop)

    def write_record(self):
        record = self.image / "usr" / "local" / "share" / "orrery-image" / "bundle.json"
        record.parent.mkdir(parents=True, exist_ok=True)
        record.write_text(json.dumps(self.record))

    def run_check(self):
        return check.check("ghcr.io/o/orrery-server@sha256:x", "linux/arm64", self.bundles, VERSION)

    def test_accepts_the_image_of_exactly_the_bundle(self):
        self.assertIn("is exactly orrery-server-0.10.0-linux-arm64.tar.xz (3 files)", self.run_check())

    def test_refuses_changed_extra_or_missing_files(self):
        cases = [
            ("runtime/bin/node", b"other node", "different bytes: runtime/bin/node"),
            ("extra.js", b"x", "not in the bundle: extra.js"),
        ]
        for name, data, message in cases:
            with self.subTest(name=name):
                path = self.image / "opt" / "orrery" / name
                old = path.read_bytes() if path.exists() else None
                path.write_bytes(data)
                with self.assertRaisesRegex(RuntimeError, message):
                    self.run_check()
                if old is None:
                    path.unlink()
                else:
                    path.write_bytes(old)
        (self.image / "opt" / "orrery" / "workflows" / "a.yaml").unlink()
        with self.assertRaisesRegex(RuntimeError, "missing from /opt/orrery: workflows/a.yaml"):
            self.run_check()

    def test_refuses_an_image_built_from_another_manifest_or_unsigned(self):
        for key, value in (("manifestSha256", "0" * 64), ("trust", "unsigned-dev")):
            with self.subTest(key=key):
                saved = dict(self.record)
                self.record[key] = value
                self.write_record()
                with self.assertRaisesRegex(RuntimeError, key):
                    self.run_check()
                self.record = saved
                self.write_record()

    def test_refuses_an_archive_that_is_not_its_manifests(self):
        archive = self.bundles / f"orrery-server-{VERSION}-linux-arm64.tar.xz"
        archive.write_bytes(archive.read_bytes() + b"\0")
        with self.assertRaisesRegex(RuntimeError, "not the archive its manifest names"):
            self.run_check()


if __name__ == "__main__":
    unittest.main()
