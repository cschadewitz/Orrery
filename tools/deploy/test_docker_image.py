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



def load_agents(lib):
    """docker/server/orrery-agents, reading the host program and its lock from LIB."""
    import importlib.machinery
    path = str(REPO / "docker" / "server" / "orrery-agents")
    loader = importlib.machinery.SourceFileLoader("orrery_agents", path)
    spec = importlib.util.spec_from_loader("orrery_agents", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    module.LIB = lib
    return module


def tgz(files):
    """An npm tarball: everything under `package/`."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, data in files.items():
            member = tarfile.TarInfo(f"package/{name}")
            member.size, member.mode = len(data), 0o755
            tar.addfile(member, io.BytesIO(data))
    return buffer.getvalue()


class OrreryAgents(unittest.TestCase):
    """The image's `orrery-agents`: the lock's tarballs at the lock's integrity, installed by the
    managed host's own program; a stub download, no network."""

    def setUp(self):
        import base64
        self.tmp = Path(tempfile.mkdtemp(prefix="orrery-agents-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.lib = self.tmp / "lib"
        self.lib.mkdir()
        shutil.copy(REPO / "tools" / "deploy" / "orrery-host-agents.py", self.lib)
        self.home = self.tmp / "home"
        self.home.mkdir(mode=0o700)
        self.tarballs = {
            "https://registry.npmjs.org/@openai/codex/-/codex-linux-x64.tgz":
                tgz({"vendor/x86_64-unknown-linux-musl/bin/codex": b"#!/bin/sh\nexit 1\n"}),
            "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp.tgz":
                tgz({"dist/index.js": b"// acp\n"}),
        }
        packages = [
            {"path": "node_modules/@agentclientprotocol/codex-acp", "version": "2.9.0",
             "tarball": "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp.tgz"},
            {"path": "node_modules/@openai/codex-linux-x64", "version": "0.171.0-linux-x64",
             "tarball": "https://registry.npmjs.org/@openai/codex/-/codex-linux-x64.tgz"},
        ]
        for package in packages:
            package["integrity"] = "sha512-" + base64.b64encode(
                hashlib.sha512(self.tarballs[package["tarball"]]).digest()).decode()
        (self.lib / "host-agents.lock.json").write_text(json.dumps({
            "schema": "orrery-host-agents-lock/1", "platform": "linux-x64",
            "agents": {"codex": {"version": "0.171.0", "packages": packages}}}))
        self.agents = load_agents(self.lib)
        self.host = self.agents.load_host()
        environment = patch.dict(os.environ, {"HOME": str(self.home)})
        environment.start()
        self.addCleanup(environment.stop)
        machine = patch("platform.machine", return_value="x86_64")
        self.machine = machine.start()
        self.addCleanup(machine.stop)

    def download(self, url, _limit):
        return self.tarballs[url]

    def root(self):
        return self.home / ".local" / "share" / "orrery-server"

    def test_installs_the_locked_packages_with_the_hosts_own_program(self):
        self.assertTrue(self.agents.install(self.host, "codex", download=self.download))
        target = self.root() / "agents" / "codex" / "0.171.0"
        self.assertTrue((target / "files/node_modules/@agentclientprotocol/codex-acp/dist/index.js").is_file())
        self.assertEqual(os.stat(self.root() / "agents" / "codex" / "home").st_mode & 0o777, 0o700)
        self.assertEqual(list((self.home / ".cache" / "orrery-courier").iterdir()), [])
        root, versions = self.agents.installed_versions(self.host, ["codex"])
        yaml = self.agents.config_yaml(["codex"], root, versions)
        self.assertIn("command: /opt/orrery/runtime/bin/node", yaml)
        self.assertIn(f"CODEX_HOME: {self.root()}/agents/codex/home", yaml)

    def test_a_tampered_tarball_is_refused_and_nothing_is_installed(self):
        url = next(iter(self.tarballs))
        self.tarballs[url] = self.tarballs[url] + b"\0"
        with self.assertRaisesRegex(self.agents.Refused, "does not match its pinned integrity"):
            self.agents.install(self.host, "codex", download=self.download)
        self.assertFalse((self.root() / "agents" / "codex" / "0.171.0").exists())
        self.assertEqual(list((self.home / ".cache" / "orrery-courier").iterdir()), [])

    def test_codex_signs_in_and_checks_with_the_file_credential_store(self):
        self.assertEqual(self.host.AGENTS["codex"]["login"][:2], ["-c", 'cli_auth_credentials_store="file"'])
        self.assertEqual(self.host.AGENTS["codex"]["status"][:2], ["-c", 'cli_auth_credentials_store="file"'])

    def test_a_pinned_version_not_installed_is_named_and_the_old_one_kept(self):
        old = self.root() / "agents" / "codex" / "0.170.0"
        old.mkdir(parents=True)
        for path in (self.home / ".local", self.home / ".local" / "share", self.root(), self.root() / "agents",
                     self.root() / "agents" / "codex", old):
            os.chmod(path, 0o755)
        with self.assertRaisesRegex(self.agents.Refused, r"pinned version 0\.171\.0 not installed \(installed: 0\.170\.0\)"):
            self.agents.installed_versions(self.host, ["codex"])
        self.assertTrue(old.is_dir())

    def test_on_arm64_install_and_status_say_unavailable(self):
        self.machine.return_value = "aarch64"
        with patch("builtins.print") as printed:
            self.assertFalse(self.agents.install(self.host, "codex", download=self.download))
            self.agents.status(self.host)
        lines = [json.loads(call.args[0].split(": ", 1)[1]) for call in printed.call_args_list]
        self.assertEqual(lines[0]["result"], "unavailable")
        self.assertIn("unavailable for linux-arm64", lines[0]["detail"])
        self.assertTrue(all("unavailable for linux-arm64" in item["unavailable"] for item in lines[1]["status"]))
        self.assertFalse((self.root() / "agents").exists())


if __name__ == "__main__":
    unittest.main()
