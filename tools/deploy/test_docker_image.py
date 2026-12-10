"""The Orrery server image's bundle verification (docker/server/verify-bundle.py) and staging
(tools/docker/stage-bundle.py), #1859. No network and no Docker: cosign is a stub, and the
bundles are small archives in the server bundle's own format. The real build and smoke test
run in the image workflow (tools/docker/build-image.sh, tools/docker/smoke.mjs)."""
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
EPOCH = 1796880868
CREATED = "2026-12-10T05:34:28Z"
SHA = "75c95cbc689759cedeaba0091676dcfb4145ef4e"
VERSION = "0.9.0"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


verify = load("verify_bundle", REPO / "docker" / "server" / "verify-bundle.py")
stage = load("stage_bundle", REPO / "tools" / "docker" / "stage-bundle.py")
ADAPTER = REPO / "tools" / "deploy" / "orrery-release.py"


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def make_bundle(directory, platform="linux-x64", version=VERSION, sha=SHA, mtime=EPOCH, files=None):
    """An archive and manifest laid out as tools/deploy/server-bundle.py writes them."""
    stem = f"orrery-server-{version}-{platform}"
    files = files or {
        "orrery-daemon.mjs": (b"console.log('daemon')\n", False),
        "runtime/bin/node": (b"\x7fELF node\n", True),
        "workflows/ai-sdlc.yaml": (b"name: ai-sdlc\n", False),
    }
    archive = directory / f"{stem}.tar.xz"
    with tarfile.open(archive, "w:xz", format=tarfile.PAX_FORMAT) as tar:
        dirs = sorted({"/".join(name.split("/")[:i]) for name in files for i in range(1, name.count("/") + 1)})
        for name in [""] + dirs:
            member = tarfile.TarInfo(f"{stem}/{name}" if name else stem)
            member.type, member.mode, member.mtime = tarfile.DIRTYPE, 0o755, mtime
            tar.addfile(member)
        for name, (data, executable) in sorted(files.items()):
            member = tarfile.TarInfo(f"{stem}/{name}")
            member.size, member.mode, member.mtime = len(data), 0o755 if executable else 0o644, mtime
            tar.addfile(member, io.BytesIO(data))
    manifest = {"schema": "orrery-server-bundle/1", "name": "orrery-server", "version": version, "sourceSha": sha,
                "platform": platform, "root": stem, "entry": "orrery-daemon.mjs",
                "archive": {"name": archive.name, "sha256": sha256(archive.read_bytes()), "size": archive.stat().st_size},
                "node": {"path": "runtime/bin/node", "version": "v24.22.3"}}
    (directory / f"{stem}.manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    (directory / f"{stem}.manifest.json.sigstore.json").write_text("{}\n")
    return stem


class VerifyBundle(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="orrery-image-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.bundle = self.tmp / "bundle"
        self.bundle.mkdir()
        self.out = self.tmp / "out"
        self.stem = make_bundle(self.bundle)

    def run_verify(self, trust="unsigned-dev", **overrides):
        args = {"--bundle": self.bundle, "--adapter": ADAPTER, "--arch": "amd64", "--version": VERSION,
                "--revision": SHA, "--source-date-epoch": str(EPOCH), "--created": CREATED, "--trust": trust,
                "--out": self.out}
        args.update({f"--{key.replace('_', '-')}": value for key, value in overrides.items()})
        verify.main([str(part) for pair in args.items() for part in pair])

    def test_lays_out_exactly_the_archive_with_its_digests(self):
        self.run_verify()
        root = self.out / "opt" / "orrery"
        self.assertEqual((root / "runtime" / "bin" / "node").read_bytes(), b"\x7fELF node\n")
        self.assertEqual(os.stat(root / "runtime" / "bin" / "node").st_mode & 0o777, 0o755)
        self.assertEqual(os.stat(root / "orrery-daemon.mjs").st_mode & 0o777, 0o644)
        self.assertEqual({p.stat().st_mtime for p in root.rglob("*")} | {root.stat().st_mtime}, {EPOCH})
        listing = (self.out / verify.RECORD_DIR / "bundle.sha256").read_text().splitlines()
        expected = {"orrery-daemon.mjs": b"console.log('daemon')\n", "runtime/bin/node": b"\x7fELF node\n",
                    "workflows/ai-sdlc.yaml": b"name: ai-sdlc\n"}
        self.assertEqual(listing, [f"{sha256(data)}  /opt/orrery/{name}" for name, data in sorted(expected.items())])
        record = json.loads((self.out / verify.RECORD_DIR / "bundle.json").read_text())
        self.assertEqual((record["version"], record["sourceSha"], record["platform"], record["trust"]),
                         (VERSION, SHA, "linux-x64", "unsigned-dev"))

    def test_a_tampered_archive_is_refused_and_nothing_is_laid_out(self):
        with open(self.bundle / f"{self.stem}.tar.xz", "ab") as stream:
            stream.write(b"x")
        with self.assertRaisesRegex(verify.Refused, "does not match its manifest digest"):
            self.run_verify()
        self.assertFalse(self.out.exists())

    def test_build_arguments_must_be_what_the_bundle_says(self):
        cases = {
            "revision": ("0" * 40, "is not the bundle's commit"),
            "source_date_epoch": ((str(EPOCH + 1), "2026-12-10T05:34:29Z"), "is not the bundle's commit time"),
            "created": ("2026-12-10T05:34:29Z", "is not SOURCE_DATE_EPOCH as UTC"),
            "version": ("0.9.1", "no orrery-server-0.9.1-linux-x64 bundle"),
            "arch": ("riscv64", "no Orrery server bundle for linux/riscv64"),
            "trust": ("none", "ORRERY_BUNDLE_TRUST must be one of"),
        }
        for key, (value, message) in cases.items():
            overrides = {"source_date_epoch": value[0], "created": value[1]} if key == "source_date_epoch" else {key: value}
            with self.subTest(key=key), self.assertRaisesRegex(verify.Refused, message):
                self.run_verify(**overrides)
            self.assertFalse(self.out.exists())

    def test_the_target_architecture_picks_its_own_bundle(self):
        make_bundle(self.bundle, platform="linux-arm64",
                    files={"orrery-daemon.mjs": (b"arm\n", False), "runtime/bin/node": (b"arm node\n", True)})
        self.run_verify(arch="arm64")
        self.assertEqual((self.out / "opt" / "orrery" / "orrery-daemon.mjs").read_bytes(), b"arm\n")
        self.assertEqual(json.loads((self.out / verify.RECORD_DIR / "bundle.json").read_text())["platform"], "linux-arm64")

    def signed(self, cosign_exit):
        """The adapter's offline verification with a stub cosign and a trusted root it pins."""
        adapter = verify.load_adapter(ADAPTER)
        root = self.bundle / adapter.PUSHED_TRUSTED_ROOT
        root.write_text('{"mediaType": "trusted root"}\n')
        log = self.tmp / "cosign.log"
        script = self.tmp / "cosign"
        script.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$@\" > {log}\nexit {cosign_exit}\n")
        script.chmod(0o755)
        with patch.object(adapter, "TRUSTED_ROOT_SHA256", (sha256(root.read_bytes()),)), \
                patch.object(adapter.BundleSource, "cosign", lambda _self: script):
            manifest = verify.verify_signed(adapter, self.bundle, VERSION, "linux-x64")
        return manifest, log.read_text().splitlines()

    def test_signed_bundles_go_through_the_adapters_pinned_offline_verification(self):
        manifest, args = self.signed(0)
        self.assertEqual(manifest["sourceSha"], SHA)
        adapter = verify.load_adapter(ADAPTER)
        self.assertIn(adapter.BUNDLE_SIGNER, args)
        self.assertIn("--trusted-root", args)
        self.assertEqual(args[args.index("--certificate-github-workflow-trigger") + 1], "workflow_dispatch")

    def test_a_signature_from_anyone_else_is_refused(self):
        with self.assertRaisesRegex(verify.Refused, "Bundle signature refused"):
            self.signed(1)

    def test_a_trusted_root_the_adapter_does_not_pin_is_refused(self):
        adapter = verify.load_adapter(ADAPTER)
        (self.bundle / adapter.PUSHED_TRUSTED_ROOT).write_text("{}\n")
        script = self.tmp / "cosign"
        script.write_text("#!/bin/sh\nexit 0\n")
        script.chmod(0o755)
        with patch.object(adapter.BundleSource, "cosign", lambda _self: script), \
                self.assertRaisesRegex(verify.Refused, "not one this release trusts"):
            verify.verify_signed(adapter, self.bundle, VERSION, "linux-x64")


class StageBundle(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="orrery-stage-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)

    def test_build_arguments_come_from_the_staged_manifests(self):
        make_bundle(self.tmp)
        make_bundle(self.tmp, platform="linux-arm64")
        self.assertEqual(stage.build_arguments(self.tmp, "signed"), {
            "ORRERY_VERSION": VERSION, "ORRERY_REVISION": SHA, "SOURCE_DATE_EPOCH": str(EPOCH),
            "ORRERY_CREATED": CREATED, "ORRERY_BUNDLE_TRUST": "signed",
            "ORRERY_PLATFORMS": "linux/arm64,linux/amd64"})

    def test_bundles_that_disagree_are_refused(self):
        make_bundle(self.tmp)
        make_bundle(self.tmp, platform="linux-arm64", sha="1" * 40)
        with self.assertRaisesRegex(stage.Refused, "disagree on version and commit"):
            stage.build_arguments(self.tmp, "signed")

    def test_an_unsigned_bundle_is_staged_without_signature_or_verifier(self):
        source = self.tmp / "source"
        source.mkdir()
        make_bundle(source)
        (source / "unrelated.txt").write_text("x")
        out = self.tmp / "out"
        out.mkdir()
        stage.copy_bundles(source, out, signed=False)
        self.assertEqual(sorted(p.name for p in out.iterdir()),
                         [f"orrery-server-{VERSION}-linux-x64.manifest.json", f"orrery-server-{VERSION}-linux-x64.tar.xz"])


if __name__ == "__main__":
    unittest.main()
