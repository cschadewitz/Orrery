"""The Orrery server image's bundle verification (docker/server/verify-bundle.py) and staging
(tools/docker/stage-bundle.py), #1859. No network and no Docker: cosign is a stub, and the
bundles are small archives in the server bundle's own format. The real build and smoke test
run in the image workflow (tools/docker/build-image.sh, tools/docker/smoke.mjs)."""
import email.message
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import platform as host
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import types
import unittest
import urllib.parse
import urllib.request
import urllib.response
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


COMPATIBILITY = {"storeEpoch": "operator-journals-v4", "protocol": {"major": 2, "minor": 77}}


def make_bundle(directory, platform="linux-x64", version=VERSION, sha=SHA, mtime=EPOCH, files=None,
                compatibility=COMPATIBILITY):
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
    if compatibility is not None:
        manifest["compatibility"] = compatibility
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

    def signed(self, cosign_exit, platform="linux-x64"):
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
            manifest = verify.verify_signed(adapter, self.bundle, VERSION, platform)
        self.assertEqual(adapter.BUNDLE_PLATFORM, "linux-x64")
        return manifest, log.read_text().splitlines()

    def test_a_signed_arm64_bundle_is_selected_and_verified_beside_the_x64_one(self):
        # The image build for linux/arm64 checks the arm64 files, whichever adapter is in the
        # tree: one that takes the platform as `target` (#1858) or one before it.
        make_bundle(self.bundle, platform="linux-arm64", sha=SHA,
                    files={"orrery-daemon.mjs": (b"arm\n", False), "runtime/bin/node": (b"arm node\n", True)})
        manifest, args = self.signed(0, "linux-arm64")
        self.assertEqual((manifest["platform"], manifest["root"]), ("linux-arm64", f"orrery-server-{VERSION}-linux-arm64"))
        self.assertEqual(args[1], str(self.bundle / f"orrery-server-{VERSION}-linux-arm64.manifest.json"))
        self.assertEqual(args[args.index("--bundle") + 1],
                         str(self.bundle / f"orrery-server-{VERSION}-linux-arm64.manifest.json.sigstore.json"))
        manifest, args = self.signed(0, "linux-x64")
        self.assertEqual(manifest["platform"], "linux-x64")
        self.assertEqual(args[1], str(self.bundle / f"orrery-server-{VERSION}-linux-x64.manifest.json"))

    def test_every_adapter_call_names_its_platform(self):
        # An adapter with the explicit `target` keyword gets it; one before it is driven by its
        # BUNDLE_PLATFORM for exactly that call, and finds it unchanged afterwards.
        legacy = types.SimpleNamespace(BUNDLE_PLATFORM="linux-x64")
        seen = []
        def before(directory, version):
            seen.append(legacy.BUNDLE_PLATFORM)
            raise RuntimeError("refused")
        with self.assertRaisesRegex(RuntimeError, "refused"):
            verify.for_platform(legacy, before, "dir", VERSION, platform="linux-arm64")
        self.assertEqual((seen, legacy.BUNDLE_PLATFORM), (["linux-arm64"], "linux-x64"))
        def explicit(directory, version, *, target):
            return (directory, version, target, legacy.BUNDLE_PLATFORM)
        self.assertEqual(verify.for_platform(legacy, explicit, "dir", VERSION, platform="linux-arm64"),
                         ("dir", VERSION, "linux-arm64", "linux-x64"))
        adapter = verify.load_adapter(ADAPTER)
        for name in ("verify_bundle", "fetch_bundle"):
            function = getattr(adapter.BundleSource, name)
            if "target" in verify.inspect.signature(function).parameters:
                # The adapter in this tree has no default to fall back on (#1858).
                self.assertIs(verify.inspect.signature(function).parameters["target"].default,
                              verify.inspect.Parameter.empty)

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
            "ORRERY_PROTOCOL": "2.77", "ORRERY_STORE_EPOCH": "operator-journals-v4",
            "ORRERY_PLATFORMS": "linux/arm64,linux/amd64"})

    def test_the_protocol_and_store_epoch_labels_come_from_every_manifest(self):
        make_bundle(self.tmp)
        make_bundle(self.tmp, platform="linux-arm64", compatibility={**COMPATIBILITY, "storeEpoch": "other-v5"})
        with self.assertRaisesRegex(stage.Refused, "disagree on protocol and store epoch"):
            stage.build_arguments(self.tmp, "signed")
        make_bundle(self.tmp, platform="linux-arm64", compatibility=None)
        with self.assertRaisesRegex(stage.Refused, "linux-arm64 manifest does not record its protocol"):
            stage.build_arguments(self.tmp, "signed")

    def test_bundles_that_disagree_are_refused(self):
        make_bundle(self.tmp)
        make_bundle(self.tmp, platform="linux-arm64", sha="1" * 40)
        with self.assertRaisesRegex(stage.Refused, "disagree on version and commit"):
            stage.build_arguments(self.tmp, "signed")

    def test_release_fetches_and_verifies_the_platform_it_names(self):
        # `--release X --platform linux-arm64`: the arm64 files by their own record, verified as
        # arm64, with the adapter in this tree, whichever API it has.
        adapter = stage.load_adapter()
        published = self.tmp / "published"
        published.mkdir()
        make_bundle(published)
        make_bundle(published, platform="linux-arm64", files={"orrery-daemon.mjs": (b"arm\n", False),
                                                              "runtime/bin/node": (b"arm node\n", True)})
        def record(platform):
            token = (adapter.bundle_record_token(target=platform) if hasattr(adapter, "bundle_record_token")
                     else "-server-run")
            digests = " ".join("sha256:" + sha256((published / f"orrery-server-{VERSION}-{platform}{suffix}").read_bytes())
                               for suffix in (".tar.xz", ".manifest.json", ".manifest.json.sigstore.json"))
            return f"<!-- orrery{token}: 55 {digests} -->"
        explicit = hasattr(adapter, "bundle_record_token")
        body = "Notes.\n\n" + ("\n\n".join((record("linux-x64"), record("linux-arm64"))) if explicit
                                 else record("linux-arm64"))
        release = {"tag_name": f"v{VERSION}", "draft": False, "prerelease": False, "body": body,
                   "assets": [{"name": p.name, "browser_download_url": f"https://downloads.test/{p.name}",
                               "digest": "sha256:" + sha256(p.read_bytes())} for p in sorted(published.iterdir())]}
        fetched = []
        def download(url, target, limit, accept=None):
            if url.endswith(f"/releases/tags/v{VERSION}"):
                Path(target).write_text(json.dumps(release))
            else:
                fetched.append(url.rsplit("/", 1)[1])
                shutil.copyfile(published / url.rsplit("/", 1)[1], target)
        script = self.tmp / "cosign"
        script.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$2\" >> {self.tmp / 'cosign.log'}\nexit 0\n")
        script.chmod(0o755)
        out = self.tmp / "out"
        out.mkdir()
        with patch.object(adapter, "download", download), \
                patch.object(adapter.BundleSource, "cosign", lambda _self: script):
            stage.fetch_release(adapter, VERSION, out, self.tmp / "cache", ["linux-arm64"])
        arm64 = [f"orrery-server-{VERSION}-linux-arm64{suffix}"
                 for suffix in (".tar.xz", ".manifest.json", ".manifest.json.sigstore.json")]
        self.assertEqual(sorted(fetched), sorted(arm64))
        self.assertEqual(sorted(p.name for p in out.iterdir()), sorted(arm64))
        self.assertEqual(set((self.tmp / "cosign.log").read_text().splitlines()),
                         {str(out / f"orrery-server-{VERSION}-linux-arm64.manifest.json")})
        self.assertEqual(stage.build_arguments(out, "signed")["ORRERY_PLATFORMS"], "linux/arm64")
        self.assertEqual(adapter.BUNDLE_PLATFORM, "linux-x64")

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



AGENTS_SCRIPT = REPO / "docker" / "server" / "orrery-agents"


def load_agents():
    """docker/server/orrery-agents as a module. Its functions take the host program (load_host(LIB))
    explicitly, so a test hands it a copy in a temporary directory."""
    import importlib.machinery
    loader = importlib.machinery.SourceFileLoader("orrery_agents", str(AGENTS_SCRIPT))
    spec = importlib.util.spec_from_loader("orrery_agents", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class Transport(urllib.request.BaseHandler):
    """Stands in for the network: ROUTES maps a URL to (status, headers, body), or (status, headers,
    body, final URL) for a response that says it came from elsewhere; every request is recorded. Runs
    before urllib's own handlers."""
    handler_order = 100

    def __init__(self, routes):
        self.routes, self.requested = routes, []

    def open(self, request):
        url = request.full_url
        self.requested.append(url)
        status, headers, body, *final = self.routes[url]
        message = email.message.Message()
        for name, value in headers.items():
            message[name] = value
        response = urllib.response.addinfourl(io.BytesIO(body), message, final[0] if final else url, status)
        response.msg = "synthetic"
        return response

    https_open = http_open = open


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
            {"path": "node_modules/@agentclientprotocol/codex-acp", "version": "2.18.0",
             "tarball": "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp.tgz"},
            {"path": "node_modules/@openai/codex-linux-x64", "version": "0.180.0-linux-x64",
             "tarball": "https://registry.npmjs.org/@openai/codex/-/codex-linux-x64.tgz"},
        ]
        for package in packages:
            package["integrity"] = "sha512-" + base64.b64encode(
                hashlib.sha512(self.tarballs[package["tarball"]]).digest()).decode()
        (self.lib / "host-agents.lock.json").write_text(json.dumps({
            "schema": "orrery-host-agents-lock/1", "platform": "linux-x64",
            "agents": {"codex": {"version": "0.180.0", "packages": packages}}}))
        self.agents = load_agents()
        self.host = self.agents.load_host(self.lib)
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
        target = self.root() / "agents" / "codex" / "0.180.0"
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
        self.assertFalse((self.root() / "agents" / "codex" / "0.180.0").exists())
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
        with self.assertRaisesRegex(self.agents.Refused, r"pinned version 0\.180\.0 not installed \(installed: 0\.170\.0\)"):
            self.agents.installed_versions(self.host, ["codex"])
        self.assertTrue(old.is_dir())

    def test_the_production_entry_point_ignores_any_library_named_in_the_environment(self):
        # A helper that would mark its import, and a lock beside it, named by the variable that
        # used to choose both.
        hostile = self.tmp / "hostile"
        hostile.mkdir()
        marker = self.tmp / "hostile-helper-ran"
        (hostile / "orrery-host-agents.py").write_text(f"open({str(marker)!r}, 'w').close()\n")
        shutil.copy(self.lib / "host-agents.lock.json", hostile)
        environment = {**os.environ, "HOME": str(self.home), "ORRERY_AGENTS_LIB": str(hostile)}
        with patch.dict(os.environ, {"ORRERY_AGENTS_LIB": str(hostile)}):
            self.assertEqual(load_agents().LIB, Path("/usr/local/lib/orrery-image"))
        for command in (["status"], ["install", "codex"], ["config", "codex"]):
            with self.subTest(command=command):
                result = subprocess.run([sys.executable, "-I", str(AGENTS_SCRIPT), *command], env=environment,
                                        capture_output=True, text=True, timeout=60)
                self.assertFalse(marker.exists(), "the helper named by ORRERY_AGENTS_LIB was loaded")
                if not Path("/usr/local/lib/orrery-image/orrery-host-agents.py").exists():
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertIn("no agent installer at /usr/local/lib/orrery-image", result.stdout)
                    self.assertNotIn(str(hostile), result.stdout + result.stderr)

    def test_downloads_and_their_redirects_stay_on_the_npm_registry(self):
        start = "https://registry.npmjs.org/@openai/codex/-/codex-linux-x64.tgz"
        moved = "https://registry.npmjs.org/@openai/codex/-/moved.tgz"
        transport = Transport({start: (302, {"Location": moved}, b""), moved: (200, {}, b"tarball")})
        self.assertEqual(self.agents.fetch(start, 100, handlers=[transport]), b"tarball")
        self.assertEqual(transport.requested, [start, moved])
        for elsewhere in ("https://evil.example/codex.tgz", "http://registry.npmjs.org/@openai/codex/-/x.tgz",
                          "https://registry.npmjs.org.evil.example/x.tgz", "https://registry.npmjs.org:8443/x.tgz",
                          "https://user@registry.npmjs.org/x.tgz", "/relative/elsewhere.tgz"):
            with self.subTest(redirect=elsewhere):
                target = urllib.parse.urljoin(start, elsewhere)
                transport = Transport({start: (302, {"Location": elsewhere}, b""), target: (200, {}, b"evil")})
                if target.startswith("https://registry.npmjs.org/"):
                    self.assertEqual(self.agents.fetch(start, 100, handlers=[transport]), b"evil")
                    continue
                with self.assertRaisesRegex(self.agents.Refused, "redirected elsewhere"):
                    self.agents.fetch(start, 100, handlers=[transport])
                self.assertEqual(transport.requested, [start])
        transport = Transport({})
        with self.assertRaisesRegex(self.agents.Refused, "not on the npm registry"):
            self.agents.fetch("https://evil.example/codex.tgz", 100, handlers=[transport])
        self.assertEqual(transport.requested, [])

    def test_a_lock_naming_a_tarball_off_the_registry_is_refused(self):
        lock = json.loads((self.lib / "host-agents.lock.json").read_text())
        lock["agents"]["codex"]["packages"][0]["tarball"] = "https://registry.npmjs.org.evil.example/x.tgz"
        (self.lib / "host-agents.lock.json").write_text(json.dumps(lock))
        with self.assertRaisesRegex(self.agents.Refused, "outside the npm registry"):
            self.agents.install(self.host, "codex", download=self.download)
        self.assertFalse((self.root() / "agents" / "codex" / "0.180.0").exists())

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


# Synthetic values only: a refusal must print none of them, nor any part of the URL that carries
# them, its path included.
SECRET_URL = ("https://user:SYNTHETIC-TOKEN@registry.npmjs.org/SYNTHETIC-PATH-SECRET/pkg/-/pkg-1.0.0.tgz"
              "?token=SYNTHETIC-QUERY#frag")
QUERY_URL = "https://registry.npmjs.org/SYNTHETIC-PATH-SECRET/pkg/-/pkg-1.0.0.tgz?token=SYNTHETIC-QUERY#frag"
OFF_REGISTRY_URL = "https://user:SYNTHETIC-TOKEN@evil.example/SYNTHETIC-PATH-SECRET/x.tgz?token=SYNTHETIC-QUERY#frag"
UNPRINTABLE = ("SYNTHETIC-TOKEN", "SYNTHETIC-QUERY", "SYNTHETIC-PATH-SECRET", "pkg-1.0.0.tgz", "user:", "#frag",
               "https://", "evil.example", SECRET_URL, QUERY_URL, OFF_REGISTRY_URL)
PACKAGE = "node_modules/@agentclientprotocol/codex-acp 2.18.0"


class OrreryAgentsDiagnostics(unittest.TestCase):
    """What `orrery-agents` prints when it refuses a download (#2144, #2145 reviews): a fixed reason
    with the pinned package and the HTTP status where there is one, never any part of the URL. And what `install` and
    `config` print for a Claude API key file: its path, never its contents."""

    setUp = OrreryAgents.setUp

    def run_main(self, argv, routes=None):
        """main(ARGV) with the test's host program, and ROUTES in place of the network: the exit
        code and everything printed."""
        import contextlib
        build_opener = urllib.request.build_opener
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.object(self.agents, "load_host", lambda: self.host))
            stack.enter_context(patch.object(self.agents.urllib.request, "build_opener",
                                             lambda *handlers: build_opener(*handlers, Transport(routes or {}))))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            code = self.agents.main(argv)
        return code, stdout.getvalue(), stderr.getvalue()

    def set_tarball(self, url):
        lock = json.loads((self.lib / "host-agents.lock.json").read_text())
        lock["agents"]["codex"]["packages"][0]["tarball"] = url
        (self.lib / "host-agents.lock.json").write_text(json.dumps(lock))
        return lock["agents"]["codex"]["packages"]

    def assert_refused_quietly(self, result, expected):
        code, stdout, stderr = result
        self.assertEqual(code, 2, stdout + stderr)
        self.assertIn(expected, stdout)
        for value in UNPRINTABLE:
            self.assertNotIn(value, stdout + stderr)

    def test_a_lock_tarball_with_credentials_is_refused_without_printing_them(self):
        self.set_tarball(SECRET_URL)
        self.assert_refused_quietly(self.run_main(["install", "codex"]),
                                    f"outside the npm registry for {PACKAGE}; nothing was downloaded.")

    def test_a_redirect_to_a_url_with_credentials_is_refused_without_printing_it(self):
        start = self.set_tarball(QUERY_URL)[0]["tarball"]
        routes = {start: (302, {"Location": SECRET_URL}, b"")}
        self.assert_refused_quietly(self.run_main(["install", "codex"], routes),
                                    f"{PACKAGE}: A download from the npm registry was redirected elsewhere; "
                                    "nothing was installed.")

    def test_a_download_that_ends_elsewhere_is_refused_without_printing_it(self):
        start = self.set_tarball(QUERY_URL)[0]["tarball"]
        routes = {start: (200, {}, b"tarball", SECRET_URL)}
        self.assert_refused_quietly(self.run_main(["install", "codex"], routes),
                                    f"{PACKAGE}: A download from the npm registry ended elsewhere; "
                                    "nothing was installed.")

    def test_an_http_error_is_refused_without_printing_the_url(self):
        start = self.set_tarball(QUERY_URL)[0]["tarball"]
        routes = {start: (404, {}, b"SYNTHETIC-QUERY not found")}
        self.assert_refused_quietly(self.run_main(["install", "codex"], routes),
                                    f"{PACKAGE}: The download failed: HTTP 404. Nothing was installed.")

    def test_a_tarball_over_the_limit_is_refused_without_printing_the_url(self):
        start = self.set_tarball(QUERY_URL)[0]["tarball"]
        self.host.TARBALL_LIMIT = 4
        routes = {start: (200, {}, b"too large")}
        self.assert_refused_quietly(self.run_main(["install", "codex"], routes),
                                    f"{PACKAGE}: The tarball is larger than 4 bytes. Nothing was installed.")

    def test_a_tarball_off_its_integrity_is_refused_by_package_not_url(self):
        start = self.set_tarball(QUERY_URL)[0]["tarball"]
        routes = {start: (200, {}, b"not the pinned bytes")}
        self.assert_refused_quietly(self.run_main(["install", "codex"], routes),
                                    "node_modules/@agentclientprotocol/codex-acp 2.18.0 does not match its pinned integrity")

    def test_a_download_url_off_the_registry_is_refused_without_printing_it(self):
        for url in (SECRET_URL, OFF_REGISTRY_URL):
            with self.subTest(url=url):
                import contextlib
                stdout, stderr = io.StringIO(), io.StringIO()
                with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    with self.assertRaises(self.agents.Refused) as refused:
                        self.agents.fetch(url, 100, handlers=[Transport({})])
                self.assertEqual(str(refused.exception),
                                 "The tarball is not on the npm registry; nothing was downloaded.")
                for value in (*UNPRINTABLE, url):
                    self.assertNotIn(value, str(refused.exception) + stdout.getvalue() + stderr.getvalue())

    def test_install_and_config_print_the_api_key_files_path_never_its_contents(self):
        # The CodeQL "clear-text logging" alert on config_yaml: what it prints is the secret's fixed
        # name and the key file's path; the key itself is never read here.
        import base64
        key = self.tmp / "anthropic-api-key"
        key.write_text("SYNTHETIC-KEY-CONTENTS\n")
        url = "https://registry.npmjs.org/@anthropic-ai/claude-agent-sdk-linux-x64/-/claude.tgz"
        self.tarballs[url] = tgz({"claude": b"#!/bin/sh\nexit 1\n"})
        lock = json.loads((self.lib / "host-agents.lock.json").read_text())
        lock["agents"]["claude"] = {"version": "2.1.0", "packages": [{
            "path": "node_modules/@anthropic-ai/claude-agent-sdk-linux-x64", "version": "2.1.0", "tarball": url,
            "integrity": "sha512-" + base64.b64encode(hashlib.sha512(self.tarballs[url]).digest()).decode()}]}
        (self.lib / "host-agents.lock.json").write_text(json.dumps(lock))
        self.host = self.agents.load_host(self.lib)
        routes = {url: (200, {}, self.tarballs[url])}
        with patch.dict(os.environ, {"ORRERY_DOCKER_CLAUDE_API_KEY_FILE": str(key)}):
            results = {"install": self.run_main(["install", "claude"], routes),
                       "config": self.run_main(["config", "claude"])}
        for command, (code, stdout, stderr) in results.items():
            with self.subTest(command=command):
                self.assertEqual(code, 0, stdout + stderr)
                self.assertIn(f"anthropic-api-key: {{ host: local, provider: file, path: {key} }}", stdout + stderr)
                self.assertIn("ANTHROPIC_API_KEY: { secret: anthropic-api-key }", stdout + stderr)
                self.assertNotIn("SYNTHETIC-KEY-CONTENTS", stdout + stderr)


class DebianPackages(unittest.TestCase):
    """The apt layer's packages come from the base image's own snapshot, checked against the lock."""

    def test_the_lock_is_one_sorted_line_per_package(self):
        lines = [line for line in (REPO / "docker" / "server" / "debian-packages.lock").read_text().splitlines()
                 if line and not line.startswith("#")]
        self.assertTrue(lines)
        for line in lines:
            self.assertRegex(line, r"^[a-z0-9][a-z0-9.+-]+ (?:[0-9]+:)?[0-9][A-Za-z0-9.+~-]*$")
            self.assertNotRegex(line, r"\+b[0-9]+$", "source versions only, the same on every architecture")
        self.assertEqual(lines, sorted(lines, key=str.encode))
        self.assertEqual(len({line.split()[0] for line in lines}), len(lines))

    def test_the_snapshot_is_the_base_images_own_and_the_install_is_checked(self):
        dockerfile = (REPO / "docker" / "server" / "Dockerfile").read_text()
        self.assertNotIn("DEBIAN_SNAPSHOT", dockerfile)
        self.assertIn("source=docker/server/debian-packages.lock", dockerfile)
        self.assertIn('sed -n \'s|^# http://snapshot\\.debian\\.org/archive/debian', dockerfile)
        self.assertIn("diff -u /tmp/packages.locked /tmp/packages.added", dockerfile)
        # The install comes after the sources point at the snapshot, and the check after it.
        order = [dockerfile.index(text) for text in ("could not point", "apt-get -o Acquire::Check-Valid-Until=false",
                                                     "install -y", "diff -u /tmp/packages.locked")]
        self.assertEqual(order, sorted(order))

    def test_a_security_overlay_stops_once_the_base_has_its_fix(self):
        # #2270: passwd and login.defs come from one pinned debian-security snapshot until a base
        # digest carries the fix. The base's own version is checked first, the overlay's source is
        # gone before the lock check, and the lock holds exactly the overlay's version.
        dockerfile = (REPO / "docker" / "server" / "Dockerfile").read_text()
        if "security-overlay.sources" not in dockerfile:
            return
        version = re.search(r"overlay_version=(\S+);", dockerfile).group(1)
        self.assertRegex(dockerfile, r"overlay_snapshot=[0-9]{8}T[0-9]{6}Z;")
        order = [dockerfile.index(text) for text in (
            "install -y --no-install-recommends \\\n      bubblewrap",
            'dpkg --compare-versions "$base_version" ge "$overlay_version"',
            "> /etc/apt/sources.list.d/security-overlay.sources",
            '"passwd=$overlay_version" "login.defs=$overlay_version"',
            "rm /etc/apt/sources.list.d/security-overlay.sources",
            "diff -u /tmp/packages.locked")]
        self.assertEqual(order, sorted(order))
        lock = (REPO / "docker" / "server" / "debian-packages.lock").read_text().splitlines()
        for package in ("passwd", "login.defs"):
            self.assertIn(f"{package} {version}", lock)


# A stand-in `docker` for build-image.sh: it logs every call, "builds" by writing the iid and
# metadata files it is given, and answers the read-back of the built image from STUB_* files.
STUB_DOCKER = r"""#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
with open(os.environ["STUB_LOG"], "a") as log:
    log.write(json.dumps(args) + "\n")
def value(flag):
    return args[args.index(flag) + 1]
if args[:2] == ["buildx", "build"]:
    open(value("--iidfile"), "w").write("sha256:" + "1" * 64)
    open(value("--metadata-file"), "w").write(os.environ.get("STUB_METADATA", "{}"))
elif args[:2] == ["image", "inspect"]:
    if os.environ.get("STUB_LOCAL") != "1":
        sys.exit(1)
    print(314572800 if "--format" in args else "[]")
elif args[0] == "create":
    print("probe")
elif args[0] == "cp":
    open(args[2], "w").write(open(os.environ["STUB_RECORD"]).read())
elif args[:2] == ["container", "inspect"]:
    print(open(os.environ["STUB_LABELS"]).read())
"""
BUILD_IMAGE = REPO / "tools" / "docker" / "build-image.sh"
HOST = {"x86_64": ("linux-x64", "linux/amd64"), "aarch64": ("linux-arm64", "linux/arm64")}.get(host.machine())


@unittest.skipUnless(HOST and shutil.which("bash"), "build-image.sh needs bash on Linux x86_64 or aarch64")
class BuildImage(unittest.TestCase):
    """build-image.sh decides what is built, and says only what it read back from the image."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="orrery-build-image-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        (bin_dir / "docker").write_text(STUB_DOCKER)
        (bin_dir / "docker").chmod(0o755)
        self.log = self.tmp / "docker.log"
        self.bundle = self.tmp / "bundle"
        self.bundle.mkdir()
        make_bundle(self.bundle, platform=HOST[0])
        self.record = {"trust": "unsigned-dev", "version": VERSION, "sourceSha": SHA, "platform": HOST[0]}
        self.labels = {"io.github.cschadewitz.orrery.bundle-trust": "unsigned-dev",
                       "org.opencontainers.image.version": VERSION, "org.opencontainers.image.revision": SHA,
                       "org.opencontainers.image.created": CREATED,
                       "io.github.cschadewitz.orrery.protocol": "2.77",
                       "io.github.cschadewitz.orrery.store-epoch": "operator-journals-v4"}
        self.env = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "STUB_LOG": str(self.log),
                    "STUB_LOCAL": "1", "STUB_RECORD": str(self.tmp / "record.json"),
                    "STUB_LABELS": str(self.tmp / "labels.json")}
        self.env.pop("GITHUB_STEP_SUMMARY", None)

    def build(self, *args, script=BUILD_IMAGE):
        (self.tmp / "record.json").write_text(json.dumps(self.record))
        (self.tmp / "labels.json").write_text(json.dumps(self.labels))
        return subprocess.run(["bash", str(script), *map(str, args)], env=self.env, capture_output=True, text=True)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def test_reserved_buildx_options_are_refused_before_docker_is_called(self):
        reserved = (["--build-arg", "ORRERY_BUNDLE_TRUST=unsigned-dev"], ["--build-arg=DEBIAN_SNAPSHOT="],
                    ["--build-context", "bundle=/elsewhere"], ["--file", "other/Dockerfile"], ["-f", "x"],
                    ["--platform", "linux/arm64"], ["--target", "verify"], ["--label", "a=b"],
                    ["--cache-from", "type=local,src=/x"], ["--output", "type=local,dest=/x"],
                    ["--output=type=image,name=x,annotation.org.opencontainers.image.revision=0"],
                    ["--builder"], ["--annotation", "org.opencontainers.image.version=9"])
        for kind in (["--signed", self.tmp / "absent"], ["--release", "0.9.0"], ["--unsigned-dev", self.bundle]):
            for extra in reserved:
                with self.subTest(kind=kind[0], extra=extra):
                    stage = self.tmp / "stage"
                    result = self.build(*kind, "--stage", stage, "--", "--push", *extra)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("build-image: ", result.stderr)
                    self.assertEqual(self.calls(), [])
                    self.assertFalse(stage.exists())

    def test_allowed_options_pass_and_the_summary_comes_from_the_image(self):
        metadata = self.tmp / "out" / "metadata.json"
        metadata.parent.mkdir()
        result = self.build("--unsigned-dev", self.bundle, "--", "--builder", "ci", "--no-cache",
                            "--metadata-file", metadata, "-t", "extra:name", "--progress=plain")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"unsigned-dev bundle {VERSION} at {SHA}, {HOST[1]}, checked in the image", result.stdout)
        self.assertIn("300 MiB", result.stdout)
        build = next(call for call in self.calls() if call[:2] == ["buildx", "build"])
        # The wrapper's own inputs, once each, and the caller's options after them.
        self.assertEqual(build.count("--file"), 1)
        self.assertEqual(build[build.index("--file") + 1], str(REPO / "docker" / "server" / "Dockerfile"))
        self.assertEqual([build[i + 1] for i, a in enumerate(build) if a == "--platform"], [HOST[1]])
        self.assertIn("ORRERY_BUNDLE_TRUST=unsigned-dev", build)
        self.assertIn("ORRERY_PROTOCOL=2.77", build)
        self.assertIn("ORRERY_STORE_EPOCH=operator-journals-v4", build)
        self.assertEqual(build[-8:], ["--builder", "ci", "--no-cache", "-t", "extra:name", "--progress", "plain",
                                      str(REPO)])
        self.assertEqual([a for a in build if a == "--metadata-file"], ["--metadata-file"])
        self.assertTrue(metadata.exists())
        self.assertIn(["create", "--platform", HOST[1], "sha256:" + "1" * 64, "true"], self.calls())

    def test_an_image_that_does_not_say_what_was_staged_is_not_reported(self):
        for key, value in (("trust", "signed"), ("sourceSha", "0" * 40), ("platform", "linux-riscv64")):
            with self.subTest(key=key):
                self.record = {**self.record, key: value}
                result = self.build("--unsigned-dev", self.bundle)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("does not say what was staged", result.stderr)
                self.assertNotIn("Built", result.stdout)
                self.record = {"trust": "unsigned-dev", "version": VERSION, "sourceSha": SHA, "platform": HOST[0]}
        self.labels["io.github.cschadewitz.orrery.bundle-trust"] = "signed"
        result = self.build("--unsigned-dev", self.bundle)
        self.assertIn("label bundle-trust is 'signed'", result.stderr)
        self.assertNotIn("Built", result.stdout)
        self.labels["io.github.cschadewitz.orrery.bundle-trust"] = "unsigned-dev"
        self.labels["io.github.cschadewitz.orrery.store-epoch"] = ""
        result = self.build("--unsigned-dev", self.bundle)
        self.assertIn("label store-epoch is ''", result.stderr)
        self.assertNotIn("Built", result.stdout)

    def test_a_pushed_image_is_read_back_by_its_pushed_digest(self):
        digest = "sha256:" + "2" * 64
        self.env.update(STUB_LOCAL="0", STUB_METADATA=json.dumps(
            {"containerimage.digest": digest, "image.name": "registry.test:5000/o/orrery-server:0.9.0,o/x:latest"}))
        result = self.build("--unsigned-dev", self.bundle, "--", "--push")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(["create", "--platform", HOST[1], f"registry.test:5000/o/orrery-server@{digest}", "true"],
                      self.calls())
        self.assertNotIn("MiB", result.stdout)
        # Neither loaded nor pushed: nothing to read back, so nothing is reported.
        self.env.update(STUB_METADATA="{}")
        result = self.build("--unsigned-dev", self.bundle, "--", "--output", "type=image,name=x")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("neither loaded here nor pushed", result.stderr)

    def test_a_rust_daemon_goes_only_into_a_bundle_that_is_still_to_be_made(self):
        result = self.build("--unsigned-dev", self.bundle, "--rust-daemon", sys.executable)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--rust-daemon goes with --from-checkout", result.stderr)
        self.assertEqual(self.calls(), [])

    def test_from_checkout_refuses_uncommitted_changes(self):
        if not shutil.which("git"):
            self.skipTest("needs git")
        checkout = self.tmp / "checkout"
        (checkout / "tools" / "docker").mkdir(parents=True)
        script = checkout / "tools" / "docker" / "build-image.sh"
        shutil.copyfile(BUILD_IMAGE, script)
        git = ["git", "-C", str(checkout), "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        subprocess.run([*git, "init", "-q"], check=True)
        subprocess.run([*git, "add", "-A"], check=True)
        subprocess.run([*git, "commit", "-q", "-m", "x"], check=True)
        with open(script, "a") as stream:
            stream.write("# changed\n")
        result = self.build("--unsigned-dev", "--from-checkout", script=script)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("uncommitted changes", result.stderr)
        self.assertEqual(self.calls(), [])


ENTRYPOINT = REPO / "docker" / "server" / "entrypoint"
OPERATOR_CONFIG = "# restored by an operator\nversion: 1\nstoreDir: .orrery\nworkflows: []\n"


@unittest.skipUnless(shutil.which("sh") and shutil.which("flock") and shutil.which("ln"), "needs sh, flock and ln")
class Entrypoint(unittest.TestCase):
    """The entrypoint's first-start config and one-writer lock (docker/server/entrypoint, #1860),
    on a temporary state directory: its functions, loaded without the dispatch at the end, run
    against fixtures that make the races and the restored entries happen on purpose."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="orrery-entrypoint-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.state = self.tmp / "state"
        self.state.mkdir(mode=0o700)
        self.config = self.state / "orrery.config.yaml"
        self.lock = self.state / ".orrery-image.lock"
        self.outside = self.tmp / "outside"
        self.outside.write_text("someone else's file\n")
        text = ENTRYPOINT.read_text()
        functions = text[: text.index("\n# main ")]
        self.assertIn("\nSTATE=/var/lib/orrery\n", functions)
        self.library = functions.replace("\nSTATE=/var/lib/orrery\n", f"\nSTATE='{self.state}'\n", 1)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.env = {**os.environ, "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}"}
        for name in ("ORRERY_DOCKER_WORKFLOWS", "ORRERY_DOCKER_AGENTS"):
            self.env.pop(name, None)

    def script(self, commands):
        script = Path(tempfile.mkstemp(dir=self.tmp, suffix=".sh")[1])
        script.write_text(f'{self.library}\nuid=$(id -u); gid=$(id -g); name=$(id -un)\n{commands}\n')
        return str(script)

    def run_sh(self, commands):
        return subprocess.run(["sh", self.script(commands)], env=self.env, capture_output=True, text=True, timeout=20)

    def race(self, make_entry):
        """An `ln` that first makes ENTRY (shell) at the config's name, as an operator restoring or
        mounting a config would between the entrypoint's missing-file check and its publication."""
        real = shutil.which("ln", path=os.environ["PATH"])
        shim = self.bin / "ln"
        shim.write_text(f"#!/bin/sh\n{make_entry}\nexec '{real}' \"$@\"\n")
        shim.chmod(0o755)

    def leftovers(self):
        return sorted(p.name for p in self.state.iterdir() if p.name.startswith(".orrery.config.yaml."))

    def test_the_lock_outlives_a_node_process_that_the_rust_daemon_replaces(self):
        # Node keeps every descriptor but the standard streams from the program that takes its place.
        orrery = self.bin / "orrery"
        orrery.write_text(f"""#!/bin/sh
[ "$1" = serve ] || exit 0
exec 9<&-
if flock -n '{self.state}' true; then echo lost; else echo held; fi
""")
        orrery.chmod(0o755)
        self.library = (self.library.replace("/usr/local/bin/orrery", str(orrery))
                        .replace("\nWORKSPACES=/workspaces\n", f"\nWORKSPACES='{self.tmp}'\n", 1))
        self.config.write_text(OPERATOR_CONFIG)
        for daemon, lock in (("rust", "held"), ("node", "lost")):
            with self.subTest(daemon=daemon):
                self.env["ORRERY_DAEMON_IMPL"] = daemon
                result = self.run_sh("check_account() { :; }\nserve")
                self.assertEqual((result.returncode, result.stdout), (0, f"{lock}\n"), result.stderr)

    def test_first_start_publishes_a_new_config_without_a_temporary_file_left(self):
        result = self.run_sh("first_start_config")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("first start: wrote", result.stderr)
        self.assertIn("  root: /workspaces\n", self.config.read_text())
        self.assertEqual(self.config.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.config.stat().st_nlink, 1)
        self.assertEqual(self.leftovers(), [])

    def test_a_config_that_appears_while_one_is_written_is_kept_and_used(self):
        quoted = OPERATOR_CONFIG.replace("'", "'\\''")
        self.race(f"printf '%s' '{quoted}' > '{self.config}'")
        result = self.run_sh("first_start_config; echo continued")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.config.read_text(), OPERATOR_CONFIG)
        self.assertIn("appeared while one was being written; kept it", result.stderr)
        self.assertNotIn("first start: wrote", result.stderr)
        self.assertIn("continued", result.stdout)
        self.assertEqual(self.leftovers(), [])

    def test_an_entry_that_appears_and_is_not_a_regular_file_is_kept_and_refused(self):
        for kind, make in (("directory", f"mkdir '{self.config}'"),
                           ("symlink", f"'{shutil.which('ln')}' -s '{self.outside}' '{self.config}'")):
            with self.subTest(kind=kind):
                self.race(make)
                result = self.run_sh("first_start_config; echo continued")
                self.assertEqual(result.returncode, 78, result.stderr)
                self.assertIn("is not a regular file", result.stderr)
                self.assertNotIn("continued", result.stdout)
                if kind == "directory":
                    self.assertTrue(self.config.is_dir())
                    self.assertEqual(list(self.config.iterdir()), [])
                    self.config.rmdir()
                else:
                    self.assertEqual(os.readlink(self.config), str(self.outside))
                    self.config.unlink()
                self.assertEqual(self.outside.read_text(), "someone else's file\n")
                self.assertEqual(self.leftovers(), [])

    def test_the_state_directory_itself_is_locked_and_a_second_writer_is_refused(self):
        first = subprocess.Popen(["sh", self.script("check_state; lock_state; echo held; exec sleep 30")],
                                 env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.addCleanup(first.communicate)
        self.addCleanup(first.kill)
        self.assertEqual(first.stdout.readline(), "held\n")
        second = self.run_sh("check_state; lock_state; echo held")
        self.assertEqual(second.returncode, 78, second.stderr)
        self.assertIn("already serving", second.stderr)
        self.assertEqual(sorted(p.name for p in self.state.iterdir()), [], "the lock created an entry")

    def test_no_entry_in_the_state_volume_is_opened_for_the_lock(self):
        # A restored volume can hold anything under any name; the lock is the directory's own.
        os.mkfifo(self.lock, 0o600)
        (self.state / "link").symlink_to(self.outside)
        (self.state / "dir").mkdir()
        before = {p.name: os.lstat(p) for p in self.state.iterdir()}
        outside = (self.outside.read_text(), self.outside.stat().st_mtime_ns)
        result = self.run_sh("check_state; lock_state; echo held")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("held", result.stdout)
        after = {p.name: os.lstat(p) for p in self.state.iterdir()}
        self.assertEqual({n: (st.st_ino, st.st_mode, st.st_mtime_ns) for n, st in after.items()},
                         {n: (st.st_ino, st.st_mode, st.st_mtime_ns) for n, st in before.items()})
        self.assertEqual((self.outside.read_text(), self.outside.stat().st_mtime_ns), outside)

    def test_a_state_path_changed_between_the_checks_and_the_open_is_refused(self):
        # The fixture changes the path in exactly that interval: after check_state recorded the
        # directory, before lock_state opens it. A FIFO must not block, and nothing is created.
        old = self.tmp / "state.old"
        other = self.tmp / "other"
        other.mkdir(mode=0o700)
        ln = shutil.which("ln")
        for kind, make in (("another directory", f"mkdir -m 0700 '{self.state}'"),
                           ("symlink to another directory", f"'{ln}' -s '{other}' '{self.state}'"),
                           ("fifo", f"mkfifo -m 0600 '{self.state}'"),
                           ("regular file", f": > '{self.state}'")):
            with self.subTest(kind=kind):
                result = self.run_sh(f"check_state; mv '{self.state}' '{old}'; {make}; lock_state; echo held")
                self.assertEqual(result.returncode, 78, result.stderr)
                self.assertIn("refused:", result.stderr)
                self.assertNotIn("held", result.stdout)
                self.assertEqual(list(other.iterdir()), [])
                self.assertEqual(list(old.iterdir()), [])
                if self.state.is_dir() and not self.state.is_symlink():
                    self.state.rmdir()
                else:
                    self.state.unlink()
                old.rename(self.state)


if __name__ == "__main__":
    unittest.main()
