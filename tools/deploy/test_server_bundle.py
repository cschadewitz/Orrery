"""Server bundle assembly and `stage --bundle` verification (#876). No network, no live
service: cosign is a stub that records its arguments, and the validation that runs the
release (demo, configs, temporary daemon hello) is replaced by a recorder. The real thing runs
in release-server-bundle.yml's clean-host check."""
import hashlib
import importlib.util
import io
import json
import lzma
import re
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import types
import unittest
import zipfile
from unittest.mock import patch


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


release = load("release", "orrery-release.py")
bundle = load("server_bundle", "server-bundle.py")
SHA = "a" * 40


class ServerBundleTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.tmp = Path(self.temporary.name)
        daemon = self.tmp / "daemon"
        (daemon / "scripted-agent").mkdir(parents=True)
        (daemon / "orrery-daemon.mjs").write_text("// daemon\n")
        (daemon / "native-io-worker.js").write_text("// worker\n")
        (daemon / "claude-pre-tool-hook.mjs").write_text("// hook\n")
        (daemon / "scripted-agent" / "main.js").write_text("// agent\n")
        runtime = self.tmp / "node-runtime"
        (runtime / "bin").mkdir(parents=True)
        (runtime / "bin" / "node").write_text("#!/bin/sh\n")
        (runtime / "LICENSE").write_text("node licence\n")
        self.files = self.tmp / "out"
        self.manifest = bundle.assemble("0.8.0", SHA, runtime / "bin" / "node", daemon, self.files, 1700000000, "v24.1.0")
        (self.files / "orrery-server-0.8.0-linux-x64.manifest.json.sigstore.json").write_text("{}")
        root = self.tmp / "srv"
        root.mkdir()
        config = {"root": str(root), "launchAudit": "all-cli-acp-and-daemon-launches-migrated",
                  "cwd": str(root), "cliConfig": str(root / "orrery.yaml"), "acpConfig": str(root / "kepler.yaml"),
                  "daemonConfig": str(root / "orrery.yaml"), "url": "http://127.0.0.1:6722", "service": "orrery",
                  "repository": "owner/repo"}
        (root / "deployment.json").write_text(json.dumps(config))
        self.deployment = release.Deployment(root / "deployment.json")
        self.cosign_log = self.tmp / "cosign.log"
        self.cosign_exit = 0
        self.validated = []

        def cosign(_self):
            script = self.tmp / "cosign"
            script.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$@\" > {self.cosign_log}\n"
                              f"echo 'error: none of the expected identities matched' >&2\nexit {self.cosign_exit}\n")
            script.chmod(0o755)
            return script

        def validate(_self, stage, target, record, env, demo_env):
            self.validated.append((stage, record, demo_env.get("ORRERY_RELEASE")))
            release.write_json(stage / ".orrery-release.json", record)
            os.rename(stage, target)
            return target

        for name, value in (("cosign", cosign), ("validate_stage", validate)):
            patcher = patch.object(release.Deployment, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        for name, value in (("system", lambda: "Linux"), ("machine", lambda: "x86_64")):
            patcher = patch.object(release.platform, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def archive(self):
        return self.files / "orrery-server-0.8.0-linux-x64.tar.xz"

    def test_assembly_is_deterministic_and_complete(self):
        first = self.manifest["archive"]["sha256"]
        again = bundle.assemble("0.8.0", SHA, self.tmp / "node-runtime" / "bin" / "node", self.tmp / "daemon",
                                self.tmp / "again", 1700000000, "v24.1.0")
        self.assertEqual(again["archive"]["sha256"], first)
        with tarfile.open(self.archive()) as tar:
            members = {member.name: member for member in tar.getmembers()}
        stem = "orrery-server-0.8.0-linux-x64/"
        for name in ("orrery-daemon.mjs", "native-io-worker.js", "claude-pre-tool-hook.mjs", "scripted-agent/main.js", "runtime/bin/node",
                     "runtime/LICENSE", "workflows/ai-sdlc.yaml", "release-compatibility.json", "package.json",
                     "orrery-server.json", "LICENSE"):
            self.assertIn(stem + name, members)
        self.assertEqual(members[stem + "runtime/bin/node"].mode, 0o755)
        self.assertEqual(members[stem + "orrery-daemon.mjs"].mode, 0o644)
        self.assertTrue(all(m.uid == 0 and m.mtime == 1700000000 for m in members.values()))
        self.assertTrue(any(name.startswith(stem + "templates/") for name in members))
        self.assertEqual(self.manifest["compatibility"],
                         json.loads((Path(__file__).parents[2] / "release-compatibility.json").read_text()))

    def test_a_faster_preset_changes_only_the_compression(self):
        def assemble(out, *extra):
            subprocess.run([sys.executable, str(Path(__file__).with_name("server-bundle.py")), "assemble",
                            "--version", "0.8.0", "--sha", SHA, "--node", str(self.tmp / "node-runtime" / "bin" / "node"),
                            "--node-version", "v24.1.0", "--daemon-dir", str(self.tmp / "daemon"),
                            "--mtime", "1700000000", "--out", str(self.tmp / out), *extra],
                           check=True, capture_output=True)
            return (self.tmp / out / self.archive().name).read_bytes()

        # Nothing asked for: the same bytes a release gets.
        self.assertEqual(assemble("default"), self.archive().read_bytes())
        fast = assemble("fast", "--xz-preset", "1")
        self.assertNotEqual(fast, self.archive().read_bytes())
        self.assertEqual(lzma.decompress(fast), lzma.decompress(self.archive().read_bytes()))

    def test_only_local_bundles_ask_for_a_faster_preset(self):
        repo = Path(__file__).resolve().parents[2]
        for workflow in (repo / ".github" / "workflows").glob("*.yml"):
            self.assertNotIn("--xz-preset", workflow.read_text(), workflow.name)

    def test_the_windows_bundle_is_a_deterministic_zip_with_node_exe(self):
        runtime = self.tmp / "node-win"
        runtime.mkdir()
        (runtime / "node.exe").write_bytes(b"MZ")
        (runtime / "LICENSE").write_text("node licence\n")
        native = self.native_files()
        manifest = bundle.assemble("0.9.0", SHA, runtime / "node.exe", self.tmp / "daemon", self.tmp / "win",
                                   1700000000, "v24.1.0", "win-x64", native)
        again = bundle.assemble("0.9.0", SHA, runtime / "node.exe", self.tmp / "daemon", self.tmp / "win-again",
                                1700000000, "v24.1.0", "win-x64", native)
        self.assertEqual(again["archive"]["sha256"], manifest["archive"]["sha256"])
        self.assertEqual(manifest["platform"], "win-x64")
        self.assertEqual(manifest["archive"]["name"], "orrery-server-0.9.0-win-x64.zip")
        self.assertEqual(manifest["node"], {"path": "runtime/node.exe", "version": "v24.1.0"})
        self.assertEqual(manifest["root"], "orrery-server-0.9.0-win-x64")
        self.assertTrue((self.tmp / "win" / "orrery-server-0.9.0-win-x64.manifest.json").is_file())
        stem = "orrery-server-0.9.0-win-x64/"
        with zipfile.ZipFile(self.tmp / "win" / "orrery-server-0.9.0-win-x64.zip") as archive:
            members = {member.filename: member for member in archive.infolist()}
            inside = json.loads(archive.read(stem + "orrery-server.json"))
            self.assertEqual(archive.read(stem + "runtime/node.exe"), b"MZ")
            self.assertEqual(archive.read(stem + "runtime/LICENSE"), b"node licence\n")
        self.assertEqual(inside["node"], "runtime/node.exe")
        self.assertEqual(inside["platform"], "win-x64")
        names = list(members)
        self.assertEqual(names[0], stem)
        self.assertIn(stem + "runtime/", names)
        self.assertNotIn(stem + "runtime/bin/node", names)
        for name in ("orrery-daemon.mjs", "native-io-worker.js", "claude-pre-tool-hook.mjs", "scripted-agent/main.js",
                     "native/diagnostics/win32-x64/first_run_windows.node", "native/diagnostics/win32-x64/hook_job.node",
                     "native/diagnostics/win32-x64/owned_fs.node",
                     "workflows/ai-sdlc.yaml", "release-compatibility.json", "package.json", "LICENSE"):
            self.assertIn(stem + name, members)
        self.assertEqual(members[stem + "runtime/node.exe"].external_attr >> 16, 0o100755)
        self.assertEqual(members[stem + "orrery-daemon.mjs"].external_attr >> 16, 0o100644)
        self.assertTrue(all(m.date_time == (2023, 11, 14, 22, 13, 20) for m in members.values()))

    def test_the_rust_daemon_goes_in_only_when_asked_for_and_only_for_its_platform(self):
        node, daemon = self.tmp / "node-runtime" / "bin" / "node", self.tmp / "daemon"

        def assemble(platform="linux-x64"):
            out = self.tmp / f"rust-{platform}"
            bundle.assemble("0.8.0", SHA, node, daemon, out, 1700000000, "v24.1.0", platform, rust_daemon=True)
            with tarfile.open(out / f"orrery-server-0.8.0-{platform}.tar.xz") as archive:
                return {member.name.split("/", 1)[-1]: member.mode for member in archive.getmembers()}

        with self.assertRaisesRegex(RuntimeError, "build-daemon.js was given no Rust daemon"):
            assemble()
        # The header of an x86-64 ELF program.
        (daemon / "orrery-daemon").write_bytes(b"\x7fELF\x02" + bytes(13) + b"\x3e\0" + bytes(44))
        programs = ("claude-sdk-adapter.mjs", "plugin-host.mjs")
        for name in programs:
            with self.assertRaisesRegex(RuntimeError, f"missing bundle input .*{name}"):
                assemble()
            (daemon / name).write_text("// started by the Rust daemon\n")
        members = assemble()
        self.assertEqual(members["orrery-daemon"], 0o755)
        self.assertEqual([members[name] for name in programs], [0o644, 0o644])
        with self.assertRaisesRegex(RuntimeError, "is not a program for linux-arm64"):
            assemble("linux-arm64")
        # Without being asked, a bundle has none of them, whatever the daemon directory holds.
        entries = bundle.collect("0.8.0", SHA, node, daemon, "v24.1.0")
        self.assertFalse({"orrery-daemon", *programs} & {target for target, _ in entries})

    def native_files(self, machine=0x8664):
        """Stand-in addons with the headers of a PE32+ DLL for `machine`."""
        directory = self.tmp / f"native-{machine:x}"
        directory.mkdir(exist_ok=True)
        data = bytearray(256)
        data[:2], data[0x3c:0x40], data[64:68] = b"MZ", (64).to_bytes(4, "little"), b"PE\0\0"
        data[68:70], data[86:88] = machine.to_bytes(2, "little"), (0x2022).to_bytes(2, "little")
        data[88:90] = b"\x0b\x02"
        for name in bundle.NATIVE_FILES:
            (directory / name).write_bytes(data)
        return directory

    def test_the_windows_bundle_needs_its_own_architectures_native_files(self):
        node = self.tmp / "node-win" / "node.exe"
        node.parent.mkdir()
        node.write_bytes(b"MZ")
        (node.parent / "LICENSE").write_text("node licence\n")

        def assemble(native, platform="win-x64"):
            runtime = node if platform == "win-x64" else self.tmp / "node-runtime" / "bin" / "node"
            bundle.assemble("0.9.0", SHA, runtime, self.tmp / "daemon", self.tmp / "refused", 1700000000,
                            "v24.1.0", platform, native)
        with self.assertRaisesRegex(RuntimeError, "required for win-x64"):
            assemble(None)
        with self.assertRaisesRegex(RuntimeError, "only for it"):
            assemble(self.native_files(), "linux-x64")
        with self.assertRaisesRegex(RuntimeError, "not a Windows x64 addon"):
            assemble(self.native_files(0xaa64))
        partial = self.native_files()
        (partial / "owned_fs.node").unlink()
        with self.assertRaisesRegex(RuntimeError, "missing native file .*owned_fs.node"):
            assemble(partial)

    def test_an_unknown_platform_is_refused(self):
        with self.assertRaisesRegex(RuntimeError, "platform must be one of"):
            bundle.assemble("0.9.0", SHA, self.tmp / "node-runtime" / "bin" / "node", self.tmp / "daemon",
                            self.tmp / "mac", 1700000000, "v24.1.0", "darwin-arm64")

    def pin_root(self, data):
        """Pin `data` as the one trusted root this release accepts, for the test's length."""
        (self.files / release.PUSHED_TRUSTED_ROOT).write_bytes(data)
        patcher = patch.object(release, "TRUSTED_ROOT_SHA256", (hashlib.sha256(data).hexdigest(),))
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_an_offline_stage_uses_a_carried_root_this_release_pins(self):
        # #1234: asked for explicitly, the carried root is checked against the pin and cosign is
        # told to use it instead of fetching one; the signature is still checked here.
        self.pin_root(b'{"mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1"}')
        self.deployment.stage_bundle(str(self.files), offline=True)
        args = self.cosign_log.read_text().splitlines()
        self.assertIn("--trusted-root", args)
        self.assertTrue(args[args.index("--trusted-root") + 1].endswith(release.PUSHED_TRUSTED_ROOT))
        self.assertIsNone(self.deployment.pushed)

    def test_an_offline_stage_refuses_a_root_this_release_does_not_pin_before_cosign(self):
        # The right shape is not enough: only the pinned digest is trusted.
        self.pin_root(b'{"mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1"}')
        (self.files / release.PUSHED_TRUSTED_ROOT).write_text(
            json.dumps({"mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1", "tlogs": []}))
        with self.assertRaisesRegex(RuntimeError, "not one this release trusts"):
            self.deployment.stage_bundle(str(self.files), offline=True)
        self.assertFalse(self.cosign_log.exists())

    def test_an_offline_stage_refuses_a_missing_oversized_or_linked_root_before_reading_it(self):
        with self.assertRaisesRegex(RuntimeError, "Pushed trusted root is missing"):
            self.deployment.stage_bundle(str(self.files), offline=True)
        (self.files / release.PUSHED_TRUSTED_ROOT).symlink_to(self.archive())
        with self.assertRaisesRegex(RuntimeError, "Pushed trusted root is missing"):
            self.deployment.stage_bundle(str(self.files), offline=True)
        (self.files / release.PUSHED_TRUSTED_ROOT).unlink()
        (self.files / release.PUSHED_TRUSTED_ROOT).write_bytes(b" " * (release.TRUSTED_ROOT_MAX + 1))
        with patch.object(release, "file_sha256", side_effect=AssertionError("read")):
            with self.assertRaisesRegex(RuntimeError, "Pushed trusted root is missing"):
                release.pushed_trusted_root(self.files)
        self.assertFalse(self.cosign_log.exists())

    def test_an_ordinary_local_stage_ignores_a_carried_root_and_cosign(self):
        # Without the explicit offline opt-in, files beside the bundle change nothing.
        self.pin_root(b'{"mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1"}')
        (self.files / "cosign-linux-amd64").write_bytes(b"not the pinned cosign")
        self.deployment.stage_bundle(str(self.files))
        self.assertNotIn("--trusted-root", self.cosign_log.read_text().splitlines())
        self.assertIsNone(self.deployment.pushed)

    def test_the_pinned_root_is_the_one_sigstore_lists_today(self):
        self.assertTrue(all(re.fullmatch(r"[0-9a-f]{64}", pin) for pin in release.TRUSTED_ROOT_SHA256))

    def test_stages_a_verified_bundle_with_relative_runtime(self):
        staged = self.deployment.stage_bundle(str(self.files))
        self.assertEqual(staged.name, "v0.8.0")
        args = self.cosign_log.read_text().splitlines()
        self.assertEqual(args[0], "verify-blob")
        self.assertTrue(args[1].endswith("orrery-server-0.8.0-linux-x64.manifest.json"))
        pairs = dict(zip(args[2::2], args[3::2]))
        self.assertEqual(pairs["--certificate-identity"],
                         "https://github.com/cschadewitz/Orrery/.github/workflows/release-server-bundle.yml@refs/heads/main")
        self.assertEqual(pairs["--certificate-oidc-issuer"], "https://token.actions.githubusercontent.com")
        self.assertEqual(pairs["--certificate-github-workflow-repository"], "cschadewitz/Orrery")
        self.assertEqual(pairs["--certificate-github-workflow-ref"], "refs/heads/main")
        self.assertEqual(pairs["--certificate-github-workflow-trigger"], "workflow_dispatch")
        self.assertTrue(pairs["--bundle"].endswith(".manifest.json.sigstore.json"))
        (stage, record, demo_release), = self.validated
        self.assertEqual(demo_release, str(stage))
        self.assertEqual((record["node"], record["entry"], record["sha"]), ("runtime/bin/node", "orrery-daemon.mjs", SHA))
        # The durable receipt: the exact signed files this release was verified from (#878).
        receipt = {}
        for kind, name in zip(("archive", "manifest", "signature"), release.bundle_names("0.8.0", target="linux-x64")[1:]):
            body = (self.files / name).read_bytes()
            receipt[kind + "Sha256"] = hashlib.sha256(body).hexdigest()
            receipt[kind + "Size"] = len(body)
        self.assertEqual(record["bundle"], receipt)
        self.assertEqual(record["bundle"]["archiveSha256"], self.manifest["archive"]["sha256"])
        meta = release.metadata(staged)
        self.assertEqual(meta["node"], str(staged / "runtime/bin/node"))
        self.assertEqual(meta["entry"], str(staged / "orrery-daemon.mjs"))
        self.assertEqual((staged / "workflows" / "ai-sdlc.yaml").read_bytes(),
                         (Path(__file__).parents[2] / "workflows" / "ai-sdlc.yaml").read_bytes())
        self.assertTrue(os.access(staged / "runtime/bin/node", os.X_OK))
        self.assertEqual([p.name for p in (self.deployment.root / "releases").iterdir()], ["v0.8.0"])

    def refused(self, message):
        with self.assertRaisesRegex(RuntimeError, message):
            self.deployment.stage_bundle(str(self.files))
        self.assertEqual(self.validated, [])
        staging = [p for p in (self.deployment.root / "releases").iterdir()]
        # Nothing unpacked: only the empty, visibly named failed stage remains.
        self.assertEqual(len(staging), 1)
        self.assertIn(".staging-", staging[0].name)
        self.assertEqual(list(staging[0].iterdir()), [])

    def test_a_signature_from_anyone_else_is_refused_before_unpacking(self):
        self.cosign_exit = 1
        self.refused("Bundle signature refused: error: none of the expected identities matched")

    def test_a_tampered_archive_is_refused_before_unpacking(self):
        data = bytearray(self.archive().read_bytes())
        data[len(data) // 2] ^= 1
        self.archive().write_bytes(bytes(data))
        self.refused("does not match its signed manifest digest")

    def test_a_manifest_for_another_version_is_refused(self):
        path = self.files / "orrery-server-0.8.0-linux-x64.manifest.json"
        manifest = json.loads(path.read_text())
        manifest["version"] = "0.8.1"
        path.write_text(json.dumps(manifest))
        self.refused("manifest version")

    def test_unsafe_archive_entries_are_refused(self):
        for name, kind in (("orrery-server-0.8.0-linux-x64/../escape", tarfile.REGTYPE),
                           ("orrery-server-0.8.0-linux-x64/link", tarfile.SYMTYPE),
                           ("elsewhere/file", tarfile.REGTYPE)):
            target = self.tmp / "unsafe.tar.xz"
            with tarfile.open(target, "w:xz") as tar:
                member = tarfile.TarInfo(name)
                member.type = kind
                if kind == tarfile.SYMTYPE:
                    member.linkname = "/etc/passwd"
                tar.addfile(member, io.BytesIO(b""))
            with self.assertRaisesRegex(RuntimeError, "Bundle entry refused"):
                release.unpack_bundle(target, "orrery-server-0.8.0-linux-x64", self.tmp / "unpacked")

    def fetch_fixture(self, body, prerelease=False, digests=None):
        names = [p.name for p in sorted(self.files.iterdir())]
        ordered = [n for suffix in (".tar.xz", ".manifest.json", ".sigstore.json") for n in names if n.endswith(suffix)]
        real = {name: release.file_sha256(self.files / name) for name in ordered}
        record = "<!-- orrery-server-run: 7 " + " ".join("sha256:" + real[n] for n in ordered) + " -->"
        api = {"tag_name": "v0.8.0", "draft": False, "prerelease": prerelease,
               "body": body.replace("RECORD", record),
               "assets": [{"name": n, "browser_download_url": "https://example.invalid/" + n,
                           "digest": "sha256:" + (digests or real)[n]} for n in ordered]}
        fetched = []

        def download(url, target, limit, accept=None):
            if url.startswith("https://api.github.com/"):
                Path(target).write_text(json.dumps(api))
            else:
                fetched.append(url.rsplit("/", 1)[1])
                Path(target).write_bytes((self.files / url.rsplit("/", 1)[1]).read_bytes())
        patcher = patch.object(release, "download", download)
        patcher.start()
        self.addCleanup(patcher.stop)
        return fetched

    def test_downloads_a_published_bundle_once_its_record_is_there(self):
        fetched = self.fetch_fixture("Notes.\n\nRECORD")
        self.assertEqual(self.deployment.stage_bundle("v0.8.0").name, "v0.8.0")
        self.assertEqual(len(fetched), 3)

    def test_fetch_only_verifies_without_a_deployment(self):
        # The update feed's publication (#877): the same fetch and verification, no staging.
        self.fetch_fixture("RECORD")
        out = self.tmp / "fetched"
        with patch.object(release.BundleSource, "cosign", release.Deployment.cosign), \
                patch("sys.stdout", new_callable=io.StringIO) as printed:
            release.fetch_only(["--cache", str(self.tmp / "cache"), "0.8.0", str(out)])
        self.assertEqual(json.loads(printed.getvalue())["archive"], self.manifest["archive"])
        self.assertEqual(sorted(p.name for p in out.iterdir()), sorted(p.name for p in self.files.iterdir()))
        self.assertIn(release.BUNDLE_SIGNER, self.cosign_log.read_text().splitlines())
        with self.assertRaises(FileExistsError):
            release.fetch_only(["--cache", str(self.tmp / "cache"), "0.8.0", str(out)])
        self.cosign_exit = 1
        with patch.object(release.BundleSource, "cosign", release.Deployment.cosign), \
                self.assertRaisesRegex(RuntimeError, "signature refused"):
            release.fetch_only(["--cache", str(self.tmp / "cache"), "0.8.0", str(self.tmp / "again")])

    def test_a_bundle_without_its_record_is_not_ready(self):
        for body in ("Notes.", "RECORD RECORD"):
            with self.subTest(body=body):
                fetched = self.fetch_fixture(body)
                with self.assertRaisesRegex(RuntimeError, "no complete server bundle yet"):
                    self.deployment.stage_bundle("v0.8.0")
                self.assertEqual(fetched, [])

    def test_assets_that_are_not_the_recorded_ones_are_not_fetched(self):
        fetched = self.fetch_fixture("RECORD", digests={n.name: "0" * 64 for n in self.files.iterdir()})
        with self.assertRaisesRegex(RuntimeError, "not the recorded one"):
            self.deployment.stage_bundle("v0.8.0")
        self.assertEqual(fetched, [])

    def test_a_prerelease_flag_must_match_the_version(self):
        self.fetch_fixture("RECORD", prerelease=True)
        with self.assertRaisesRegex(RuntimeError, "not a published release of that version"):
            self.deployment.stage_bundle("v0.8.0")

    def test_an_existing_release_is_never_overwritten(self):
        (self.deployment.root / "releases" / "v0.8.0").mkdir()
        with self.assertRaisesRegex(RuntimeError, "already exists"):
            self.deployment.stage_bundle(str(self.files))
        self.assertFalse(self.cosign_log.exists())

    # linux-arm64 (#1858): the same layout and signer as linux-x64, its own name and record.

    def arm64_bundle(self, out="arm64", mtime=1700000000):
        manifest = bundle.assemble("0.8.0", SHA, self.tmp / "node-runtime" / "bin" / "node", self.tmp / "daemon",
                                   self.tmp / out, mtime, "v24.1.0", "linux-arm64")
        return manifest

    def on_machine(self, machine):
        patcher = patch.object(release.platform, "machine", lambda: machine)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_the_arm64_bundle_is_deterministic_with_the_linux_layout(self):
        manifest = self.arm64_bundle()
        again = self.arm64_bundle("arm64-again")
        self.assertEqual((self.tmp / "arm64" / "orrery-server-0.8.0-linux-arm64.tar.xz").read_bytes(),
                         (self.tmp / "arm64-again" / "orrery-server-0.8.0-linux-arm64.tar.xz").read_bytes())
        self.assertEqual(again["archive"], manifest["archive"])
        self.assertNotEqual(self.arm64_bundle("arm64-later", 1700000002)["archive"]["sha256"],
                            manifest["archive"]["sha256"])
        self.assertEqual(manifest["platform"], "linux-arm64")
        self.assertEqual(manifest["archive"]["name"], "orrery-server-0.8.0-linux-arm64.tar.xz")
        self.assertEqual(manifest["root"], "orrery-server-0.8.0-linux-arm64")
        self.assertEqual(manifest["node"], {"path": "runtime/bin/node", "version": "v24.1.0"})
        with tarfile.open(self.tmp / "arm64" / manifest["archive"]["name"]) as tar:
            arm64 = {member.name.partition("/")[2]: member for member in tar.getmembers()}
            inside = json.loads(tar.extractfile("orrery-server-0.8.0-linux-arm64/orrery-server.json").read())
        with tarfile.open(self.archive()) as tar:
            x64 = {member.name.partition("/")[2]: member for member in tar.getmembers()}
        # The same entries, modes, owners and times as the x64 bundle: only the name differs.
        self.assertEqual(sorted(arm64), sorted(x64))
        for name, member in arm64.items():
            self.assertEqual((member.mode, member.uid, member.mtime, member.type),
                             (x64[name].mode, x64[name].uid, x64[name].mtime, x64[name].type), name)
        self.assertEqual((inside["platform"], inside["node"]), ("linux-arm64", "runtime/bin/node"))

    def test_an_arm64_host_stages_the_arm64_bundle_with_the_same_signer(self):
        self.on_machine("aarch64")
        self.arm64_bundle()
        (self.tmp / "arm64" / "orrery-server-0.8.0-linux-arm64.manifest.json.sigstore.json").write_text("{}")
        staged = self.deployment.stage_bundle(str(self.tmp / "arm64"))
        self.assertEqual(staged.name, "v0.8.0")
        args = self.cosign_log.read_text().splitlines()
        self.assertTrue(args[1].endswith("orrery-server-0.8.0-linux-arm64.manifest.json"))
        self.assertIn(release.BUNDLE_SIGNER, args)
        (_, record, _), = self.validated
        self.assertEqual(record["bundle"]["archiveSha256"],
                         release.file_sha256(self.tmp / "arm64" / "orrery-server-0.8.0-linux-arm64.tar.xz"))

    def test_each_host_takes_only_its_own_architecture(self):
        # An x64 host given only arm64 files, and an arm64 host given only x64 files, find no bundle.
        self.arm64_bundle("only-arm64")
        (self.tmp / "only-arm64" / "orrery-server-0.8.0-linux-arm64.manifest.json.sigstore.json").write_text("{}")
        with self.assertRaisesRegex(RuntimeError, "Expected one server bundle"):
            self.deployment.stage_bundle(str(self.tmp / "only-arm64"))
        self.on_machine("aarch64")
        with self.assertRaisesRegex(RuntimeError, "Expected one server bundle"):
            self.deployment.stage_bundle(str(self.files))
        # An arm64 manifest renamed to the x64 name is refused by its signed contents.
        renamed = self.tmp / "renamed"
        renamed.mkdir()
        for name in ("tar.xz", "manifest.json", "manifest.json.sigstore.json"):
            shutil.copyfile(self.tmp / "only-arm64" / f"orrery-server-0.8.0-linux-arm64.{name}",
                            renamed / f"orrery-server-0.8.0-linux-x64.{name}")
        self.on_machine("x86_64")
        with self.assertRaisesRegex(RuntimeError, "manifest platform is 'linux-arm64', expected 'linux-x64'"):
            self.deployment.stage_bundle(str(renamed))
        self.assertEqual(self.validated, [])

    def test_a_host_of_another_kind_is_refused(self):
        for machine in ("riscv64", "armv7l"):
            self.on_machine(machine)
            with self.assertRaisesRegex(RuntimeError, "for Linux x64 and arm64 hosts only"):
                self.deployment.stage_bundle(str(self.files))
        self.assertFalse(self.cosign_log.exists())

    def arm64_fetch_fixture(self, body):
        """A published release carrying both Linux bundles; BODY's X64 and ARM64 are their records."""
        self.arm64_bundle()
        (self.tmp / "arm64" / "orrery-server-0.8.0-linux-arm64.manifest.json.sigstore.json").write_text("{}")
        sources = {}
        for directory in (self.files, self.tmp / "arm64"):
            for path in directory.iterdir():
                sources[path.name] = path

        def record(token, platform_name):
            ordered = [f"orrery-server-0.8.0-{platform_name}.{suffix}"
                       for suffix in ("tar.xz", "manifest.json", "manifest.json.sigstore.json")]
            return (f"<!-- orrery{token}: 7 "
                    + " ".join("sha256:" + release.file_sha256(sources[n]) for n in ordered) + " -->")
        api = {"tag_name": "v0.8.0", "draft": False, "prerelease": False,
               "body": body.replace("X64", record("-server-run", "linux-x64"))
                           .replace("ARM64", record("-server-linux-arm64-run", "linux-arm64")),
               "assets": [{"name": n, "browser_download_url": "https://example.invalid/" + n,
                           "digest": "sha256:" + release.file_sha256(p)} for n, p in sorted(sources.items())]}
        fetched = []

        def download(url, target, limit, accept=None):
            if url.startswith("https://api.github.com/"):
                Path(target).write_text(json.dumps(api))
            else:
                fetched.append(url.rsplit("/", 1)[1])
                Path(target).write_bytes(sources[url.rsplit("/", 1)[1]].read_bytes())
        patcher = patch.object(release, "download", download)
        patcher.start()
        self.addCleanup(patcher.stop)
        return fetched

    def test_an_arm64_host_fetches_the_arm64_bundle_by_its_own_record(self):
        self.on_machine("aarch64")
        fetched = self.arm64_fetch_fixture("Notes.\n\nX64\n\nARM64")
        self.assertEqual(self.deployment.stage_bundle("v0.8.0").name, "v0.8.0")
        self.assertEqual(sorted(fetched), sorted(f"orrery-server-0.8.0-linux-arm64.{suffix}"
                                                 for suffix in ("tar.xz", "manifest.json", "manifest.json.sigstore.json")))

    def test_the_x64_record_never_vouches_for_arm64_nor_the_other_way(self):
        self.on_machine("aarch64")
        fetched = self.arm64_fetch_fixture("Notes.\n\nX64")
        with self.assertRaisesRegex(RuntimeError, "no complete linux-arm64 server bundle yet"):
            self.deployment.stage_bundle("v0.8.0")
        self.assertEqual(fetched, [])
        self.on_machine("x86_64")
        fetched = self.arm64_fetch_fixture("Notes.\n\nARM64")
        with self.assertRaisesRegex(RuntimeError, "no complete server bundle yet"):
            self.deployment.stage_bundle("v0.8.0")
        self.assertEqual(fetched, [])

    def test_fetch_only_takes_the_machine_platform_or_the_one_named(self):
        self.arm64_fetch_fixture("X64\n\nARM64")
        with patch.object(release.BundleSource, "cosign", release.Deployment.cosign), \
                patch("sys.stdout", new_callable=io.StringIO) as printed:
            release.fetch_only(["--cache", str(self.tmp / "cache"), "0.8.0", str(self.tmp / "x64")])
            release.fetch_only(["--cache", str(self.tmp / "cache"), "--platform", "linux-arm64", "0.8.0",
                                str(self.tmp / "fetched-arm64")])
        first, second = (json.loads(line) for line in printed.getvalue().splitlines())
        self.assertEqual((first["platform"], second["platform"]), ("linux-x64", "linux-arm64"))
        self.assertEqual(sorted(p.name for p in (self.tmp / "fetched-arm64").iterdir()),
                         sorted(p.name for p in (self.tmp / "arm64").iterdir()))
        self.assertIn(release.BUNDLE_SIGNER, self.cosign_log.read_text().splitlines())
        with self.assertRaises(SystemExit), patch("sys.stderr", new_callable=io.StringIO):
            release.fetch_only(["--cache", str(self.tmp / "cache"), "--platform", "win-x64", "0.8.0",
                                str(self.tmp / "win")])

    def test_every_bundle_function_needs_its_platform_named(self):
        # No default: an omitted platform is an error, never a quiet linux-x64 (#1858, Docker #1916).
        source = release.BundleSource(self.tmp / "cache")
        calls = (lambda: release.bundle_names("0.8.0"), lambda: release.bundle_record_token(),
                 lambda: release.bundle_record_re(), lambda: release.bundle_product("0.8.0", bool),
                 lambda: source.fetch_bundle("0.8.0", self.tmp), lambda: source.verify_bundle(self.tmp, "0.8.0"))
        for call in calls:
            with self.assertRaisesRegex(TypeError, "keyword-only argument: 'target'"):
                call()
        with self.assertRaisesRegex(TypeError, "positional"):
            release.bundle_names("0.8.0", "orrery", "linux-arm64")
        self.assertEqual(release.bundle_names("0.8.0", target="linux-arm64")[1], "orrery-server-0.8.0-linux-arm64.tar.xz")

    def test_versions_are_releases_or_candidates_never_dry_runs(self):
        for text in ("0.8.0-dryrun.12", "latest", "v0.8"):
            with self.assertRaisesRegex(RuntimeError, "release version"):
                self.deployment.stage_bundle(text)
        self.assertEqual(release.bundle_version("v0.8.0-rc.1"), "0.8.0-rc.1")

    def test_a_release_candidate_sorts_before_its_release(self):
        order = ["0.7.0", "0.8.0-rc.1", "0.8.0-rc.2", "0.8.0-rc.10", "0.8.0", "0.8.1", "0.10.0"]
        self.assertEqual(sorted(reversed(order), key=release.version_key), order)

    def test_a_manifest_naming_another_runtime_or_entry_is_refused_before_unpacking(self):
        path = self.files / "orrery-server-0.8.0-linux-x64.manifest.json"
        manifest = json.loads(path.read_text())
        manifest["entry"] = "../../usr/bin/evil.mjs"
        path.write_text(json.dumps(manifest))
        self.refused("unexpected runtime or entry")

    def test_bundle_records_run_only_the_fixed_runtime_and_entry(self):
        path = self.deployment.root / "releases" / "v0.8.0"
        (path / "runtime" / "bin").mkdir(parents=True)
        (path / "runtime" / "bin" / "node").write_text("")
        (path / "orrery-daemon.mjs").write_text("")
        for node, entry in (("runtime/bin/node", "packages/cli/dist/main.js"), (sys.executable, "orrery-daemon.mjs"),
                            ("runtime/bin/node", "../orrery-daemon.mjs")):
            release.write_json(path / ".orrery-release.json", {"version": "0.8.0", "source": "bundle", "node": node,
                                                              "entry": entry, "compatibility": {}})
            with self.assertRaisesRegex(RuntimeError, "unexpected runtime or entry"):
                release.metadata(path)
        (path / "orrery-daemon.mjs").unlink()
        (path / "orrery-daemon.mjs").symlink_to("/etc/passwd")
        release.write_json(path / ".orrery-release.json", {"version": "0.8.0", "source": "bundle", "node": "runtime/bin/node",
                                                          "entry": "orrery-daemon.mjs", "compatibility": {}})
        with self.assertRaisesRegex(RuntimeError, "is a link"):
            release.metadata(path)

    def test_source_records_keep_the_source_layout_only(self):
        path = self.deployment.root / "releases" / "v0.7.1"
        path.mkdir()
        for record in ({"node": "runtime/bin/node"}, {"node": sys.executable, "entry": "orrery-daemon.mjs"}):
            release.write_json(path / ".orrery-release.json", {"version": "0.7.1", "compatibility": {}, **record})
            with self.assertRaisesRegex(RuntimeError, "unexpected runtime or entry"):
                release.metadata(path)

    def test_source_stage_records_still_resolve(self):
        path = self.deployment.root / "releases" / "v0.7.0"
        path.mkdir()
        release.write_json(path / ".orrery-release.json", {"version": "0.7.0", "node": sys.executable,
                                                          "compatibility": {}})
        meta = release.metadata(path)
        self.assertEqual(meta["node"], sys.executable)
        self.assertEqual(meta["entry"], str(path / "packages/cli/dist/main.js"))

    def test_a_release_staged_before_the_rename_is_read_by_its_own_record(self):
        path = self.deployment.root / "releases" / "v0.7.0"
        path.mkdir()
        with patch.object(release, "LEGACY_RELEASE_RECORD", ".legacy-release.json"):
            release.write_json(path / ".legacy-release.json", {"version": "0.7.0", "node": sys.executable,
                                                                "compatibility": {}})
            self.assertEqual(release.metadata(path)["version"], "0.7.0")
            # Today's record, where there is one, is the one read.
            release.write_json(path / release.RELEASE_RECORD, {"version": "0.7.1", "node": sys.executable,
                                                               "compatibility": {}})
            self.assertEqual(release.metadata(path)["version"], "0.7.1")

    # The Orrery rename bridge (v0.8.1): a release after the rename is signed by the renamed
    # repository and named after the new product. Either is accepted, each exactly.
    # rename-keep-start: these tests pin both names on purpose

    def accepting(self, repository):
        """A cosign stub that accepts only REPOSITORY's identity and logs every call."""
        log = self.tmp / "cosign-calls.log"

        def cosign(_self):
            script = self.tmp / "cosign-bridge"
            script.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {log}\n"
                              f"case \"$*\" in *'--certificate-github-workflow-repository {repository} '*) exit 0;; esac\n"
                              "echo 'error: none of the expected identities matched' >&2\nexit 1\n")
            script.chmod(0o755)
            return script
        patcher = patch.object(release.Deployment, "cosign", cosign)
        patcher.start()
        self.addCleanup(patcher.stop)
        return log

    def renamed_bundle(self, product="orrery"):
        """The bundle as the tree on PRODUCT's side of the rename builds it: PRODUCT-server-*."""
        path = Path(__file__).with_name("server-bundle.py")
        module = types.ModuleType("server_bundle_" + product)
        module.__file__ = str(path)
        source = path.read_text().replace("orrery-", "orca-").replace("orca-", product + "-")
        exec(compile(source, str(path), "exec"), module.__dict__)
        (self.tmp / "daemon" / f"{product}-daemon.mjs").write_text("// daemon\n")
        out = self.tmp / product
        module.assemble("0.8.0", SHA, self.tmp / "node-runtime" / "bin" / "node", self.tmp / "daemon", out,
                        1700000000, "v24.1.0")
        (out / f"{product}-server-0.8.0-linux-x64.manifest.json.sigstore.json").write_text("{}")
        return out

    def test_bridge_accepts_a_bundle_signed_by_either_repository(self):
        self.assertEqual(set(release.BUNDLE_REPOSITORIES), {"cschadewitz/Project_Orca", "cschadewitz/Orrery"})
        self.assertEqual(release.BUNDLE_REPOSITORIES[0], release.BUNDLE_REPOSITORY)
        for index, repository in enumerate(release.BUNDLE_REPOSITORIES):
            with self.subTest(repository=repository):
                shutil.rmtree(self.deployment.root / "releases" / "v0.8.0", ignore_errors=True)
                log = self.accepting(repository)
                log.unlink(missing_ok=True)
                self.assertEqual(self.deployment.stage_bundle(str(self.files)).name, "v0.8.0")
                calls = log.read_text().splitlines()
                # Each repository is tried with its own exact identity, in order, until one verifies.
                self.assertEqual(len(calls), index + 1)
                for call, tried in zip(calls, release.BUNDLE_REPOSITORIES):
                    self.assertIn(f"--certificate-identity https://github.com/{tried}/.github/workflows/"
                                  "release-server-bundle.yml@refs/heads/main", call)
                    self.assertIn(f"--certificate-github-workflow-repository {tried} ", call)

    def test_bridge_still_refuses_any_other_repository(self):
        log = self.accepting("someone/Orrery")
        self.refused("Bundle signature refused")
        self.assertEqual(len(log.read_text().splitlines()), len(release.BUNDLE_REPOSITORIES))

    def test_bridge_stages_a_bundle_under_either_product_name(self):
        self.accepting("cschadewitz/Orrery")
        for product in ("orca", "orrery"):
            with self.subTest(product=product):
                shutil.rmtree(self.deployment.root / "releases" / "v0.8.0", ignore_errors=True)
                self.validated.clear()
                staged = self.deployment.stage_bundle(str(self.renamed_bundle(product)))
                (stage, record, demo_release), = self.validated
                self.assertEqual(record["entry"], f"{product}-daemon.mjs")
                self.assertEqual(release.metadata(staged)["entry"], str(staged / f"{product}-daemon.mjs"))
                self.assertEqual(record["bundle"]["archiveSha256"],
                                 release.file_sha256(self.tmp / product / f"{product}-server-0.8.0-linux-x64.tar.xz"))

    def test_bridge_refuses_a_bundle_that_mixes_the_names(self):
        out = self.renamed_bundle()
        path = out / "orrery-server-0.8.0-linux-x64.manifest.json"
        manifest = json.loads(path.read_text())
        manifest["entry"] = "orca-daemon.mjs"
        path.write_text(json.dumps(manifest))
        with self.assertRaisesRegex(RuntimeError, "unexpected runtime or entry"):
            self.deployment.stage_bundle(str(out))

    def test_bridge_fetches_from_the_other_repository_when_the_first_has_no_release(self):
        self.files = self.renamed_bundle()
        fetched = self.fetch_fixture("RECORD")
        fixture = release.download
        asked = []

        def download(url, target, limit, accept=None):
            asked.append(url)
            if url.startswith(f"https://api.github.com/repos/{release.BUNDLE_REPOSITORIES[0]}/"):
                raise release.urllib.error.HTTPError(url, 404, "Not Found", {}, None)
            return fixture(url, target, limit, accept)
        self.accepting(release.BUNDLE_REPOSITORIES[1])
        with patch.object(release, "download", download):
            self.assertEqual(self.deployment.stage_bundle("v0.8.0").name, "v0.8.0")
        self.assertEqual([url for url in asked if url.startswith("https://api.github.com/")],
                         [f"https://api.github.com/repos/{r}/releases/tags/v0.8.0" for r in release.BUNDLE_REPOSITORIES])
        self.assertEqual(sorted(fetched), sorted(p.name for p in self.files.iterdir()))

    def test_bridge_sets_the_daemon_environment_under_both_prefixes(self):
        env = release.both_env_names({"ORCA_RELEASE": "r", "ORRERY_ADMISSION_FILE": "a", "HOME": "h"},
                                     ["ORCA_RELEASE", "ORRERY_ADMISSION_FILE", "ORCA_DEPLOYMENT_RING"])
        self.assertEqual(env, {"ORCA_RELEASE": "r", "ORRERY_RELEASE": "r", "ORRERY_ADMISSION_FILE": "a",
                               "ORCA_ADMISSION_FILE": "a", "HOME": "h"})

    # rename-keep-start: the admission variables and daemon entries of either product
    def test_bridge_admission_guard_is_the_key_the_running_daemon_honors(self):
        pending = "/srv/orca/.pending-activation.json"
        good, bad = pending.encode(), b"/elsewhere"
        old = {"source": "bundle", "entry": "/srv/orca/releases/a/orca-daemon.mjs", "version": "0.8.1"}
        new = {"source": "bundle", "entry": "/srv/orca/releases/b/orrery-daemon.mjs", "version": "0.9.0"}
        # Both generations of a source stage run the same entry; only the record tells them apart.
        legacy_source = {"entry": "/srv/orca/releases/c/packages/cli/dist/main.js", "version": "0.8.1"}
        renamed_source = {"entry": "/srv/orca/releases/d/packages/cli/dist/main.js", "version": "0.9.0-rc.1"}
        unknown_source = {"entry": "/srv/orca/releases/e/packages/cli/dist/main.js"}
        env = lambda **keys: [b"HOME=/h", *(k.encode() + b"=" + v for k, v in keys.items())]
        both = env(ORCA_ADMISSION_FILE=good, ORRERY_ADMISSION_FILE=good)
        cases = [
            # (record, environment, guarded)
            (old, env(ORCA_ADMISSION_FILE=good), True),                 # old-only on an old daemon
            (new, env(ORRERY_ADMISSION_FILE=good), True),               # new-only on a new daemon
            (new, env(ORCA_ADMISSION_FILE=good), False),                # the old name is not read since 0.10
            (legacy_source, env(ORCA_ADMISSION_FILE=good), True),       # positively identified old source
            *((record, both, True) for record in (old, new, legacy_source, renamed_source, unknown_source)),
            (old, env(ORRERY_ADMISSION_FILE=good), False),              # only the inactive key is right
            (legacy_source, env(ORRERY_ADMISSION_FILE=good), False),
            (old, env(ORCA_ADMISSION_FILE=bad, ORRERY_ADMISSION_FILE=good), False),   # active key disagrees
            (new, env(ORRERY_ADMISSION_FILE=bad, ORCA_ADMISSION_FILE=good), False),
            (new, env(ORRERY_ADMISSION_FILE=b"", ORCA_ADMISSION_FILE=good), False),   # set but empty still wins
            (old, env(ORCA_ADMISSION_FILE=good) + [b"ORCA_ADMISSION_FILE=" + bad], False),  # ambiguous
            (old, env(ORCA_ADMISSION_FILE_X=good), False),
            (old, env(), False),
            (new, env(), False),
        ]
        # An unidentified source stage (0.9 on, or no readable version) needs both, agreeing.
        for record in (renamed_source, unknown_source, {**unknown_source, "version": "garbage"}):
            cases += [
                (record, env(ORCA_ADMISSION_FILE=good), False),
                (record, env(ORRERY_ADMISSION_FILE=good), False),
                (record, env(ORCA_ADMISSION_FILE=good, ORRERY_ADMISSION_FILE=bad), False),
                (record, env(ORCA_ADMISSION_FILE=bad, ORRERY_ADMISSION_FILE=good), False),
                (record, env(), False),
            ]
        # A legacy source stage with the keys disagreeing: only its honored ORCA_ value decides.
        cases += [
            (legacy_source, env(ORCA_ADMISSION_FILE=bad, ORRERY_ADMISSION_FILE=good), False),
            (legacy_source, env(ORCA_ADMISSION_FILE=good, ORRERY_ADMISSION_FILE=bad), True),
        ]
        for record, environment, guarded in cases:
            with self.subTest(record=record, environment=environment):
                self.assertIs(release.admission_guarded(record, environment, Path(pending)), guarded)
    # rename-keep-end

    def test_bridge_reads_either_hello_version_field(self):
        meta = {"version": "0.8.0", "compatibility": {"protocol": 3, "capabilities": []}}
        for field in ("orreryVersion", "orreryVersion"):
            release.verify_hello({field: "0.8.0", "protocol": 3, "methods": ["maintenance"]}, meta)
        with self.assertRaisesRegex(RuntimeError, "Unexpected daemon version"):
            release.verify_hello({"protocol": 3, "methods": ["maintenance"]}, meta)

    def test_bridge_reads_a_server_channel_under_either_product_name(self):
        for product in ("orrery", "orrery"):
            names = release.bundle_names("0.8.0", product, target="linux-x64")[1:]
            lines = ["version: 0.8.0", "platform: linux-x64", "sourceSha: " + SHA]
            for kind, name in zip(("archive", "manifest", "signature"), names):
                lines += [f"{kind}: {name}", f"{kind}Sha256: " + "b" * 64, f"{kind}Size: 10"]
            self.assertEqual(release.parse_server_channel("\n".join(lines) + "\n")["archive"], names[0])
    # rename-keep-end


class CosignPinTests(unittest.TestCase):
    def test_a_cached_cosign_with_another_digest_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = {"root": str(root), "launchAudit": "all-cli-acp-and-daemon-launches-migrated", "cwd": str(root),
                      "cliConfig": str(root / "a.yaml"), "acpConfig": str(root / "b.yaml"),
                      "daemonConfig": str(root / "a.yaml"), "url": "http://127.0.0.1:6722", "service": "orrery"}
            (root / "deployment.json").write_text(json.dumps(config))
            deployment = release.Deployment(root / "deployment.json")
            machine = platform.machine()
            if machine not in release.COSIGN_SHA256:
                self.skipTest("no pinned cosign for this machine")
            (root / "tools").mkdir()
            (root / "tools" / f"cosign-{release.COSIGN_VERSION}-{machine}").write_text("not cosign")
            with self.assertRaisesRegex(RuntimeError, "does not match the pinned cosign digest"):
                deployment.cosign()


class PushedCosignTests(unittest.TestCase):
    """#1234: a host with no internet access takes the pinned cosign the client pushed, by digest."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.source = release.BundleSource(self.tmp / "root")
        (self.tmp / "root").mkdir()
        self.pushed = self.tmp / "pushed"
        self.pushed.mkdir()
        self.binary = b"#!/bin/sh\necho cosign\n"
        digest = hashlib.sha256(self.binary).hexdigest()
        for target, value in ((release.platform, ("machine", lambda: "x86_64")),
                              (release, ("COSIGN_SHA256", {"x86_64": ("cosign-linux-amd64", digest)}))):
            patcher = patch.object(target, *value)
            patcher.start()
            self.addCleanup(patcher.stop)

        def no_download(*_args, **_kwargs):
            raise AssertionError("downloaded although cosign was pushed")
        patcher = patch.object(release, "download", no_download)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_installs_a_pushed_cosign_that_matches_the_pin(self):
        (self.pushed / "cosign-linux-amd64").write_bytes(self.binary)
        self.source.pushed = self.pushed
        path = self.source.cosign()
        self.assertEqual(path.read_bytes(), self.binary)
        self.assertEqual(path.stat().st_mode & 0o777, 0o700)

    def test_refuses_a_pushed_cosign_that_does_not_match(self):
        (self.pushed / "cosign-linux-amd64").write_bytes(b"something else")
        self.source.pushed = self.pushed
        with self.assertRaisesRegex(RuntimeError, "Pushed cosign does not match its pinned digest"):
            self.source.cosign()
        self.assertEqual(list((self.tmp / "root" / "tools").glob("cosign-*")), [])

    def test_refuses_a_missing_or_symlinked_pushed_cosign_without_trying_the_network(self):
        # Offline means offline: no download is attempted (`download` here would fail the test).
        self.source.pushed = self.pushed
        with self.assertRaisesRegex(RuntimeError, "Pushed cosign is missing"):
            self.source.cosign()
        (self.tmp / "elsewhere").write_bytes(self.binary)
        (self.pushed / "cosign-linux-amd64").symlink_to(self.tmp / "elsewhere")
        with self.assertRaisesRegex(RuntimeError, "Pushed cosign is missing"):
            self.source.cosign()
        self.assertEqual(list((self.tmp / "root" / "tools").glob("cosign-*")), [])


if __name__ == "__main__":
    unittest.main()
