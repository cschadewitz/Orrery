#!/usr/bin/env python3
"""Assemble the prebuilt headless server bundle and its manifest (#876). No third-party modules.

  server-bundle.py assemble [--platform linux-x64|linux-arm64|win-x64] --version X.Y.Z --sha SHA
                            --node NODE --daemon-dir DIR [--native-dir DIR] [--rust-daemon]
                            [--xz-preset 0-9] --out OUT

writes, into OUT:

  orrery-server-X.Y.Z-PLATFORM.tar.xz (linux-*) or .zip (win-x64)     the bundle
  orrery-server-X.Y.Z-PLATFORM.manifest.json                         its SHA-256 manifest (signed)

The bundle holds one top-level directory, orrery-server-X.Y.Z-PLATFORM/, with:

  orrery-daemon.mjs           the CLI, daemon and ACP facade, bundled (build-daemon.js --server)
  native-io-worker.js       the host-resources worker the daemon starts beside itself
  claude-pre-tool-hook.mjs  Orrery's Claude tool-call hook, run by the agent beside the daemon (#704)
  scripted-agent/main.js    the scripted agent `orrery demo` starts beside itself
  runtime/bin/node          the Node 24 runtime the release workflow built and tested with
                            (actions/setup-node's current 24.x, recorded in the manifest's
                            node.version; two bundles of one release may differ in patch level),
                            for the bundle's own architecture (linux-arm64 is built natively on
                            an arm64 machine, #1858; runtime/node.exe in the Windows bundle, #1238)
  runtime/LICENSE           Node's licence
  native/diagnostics/win32-x64/  Windows only, from --native-dir (required there): Orrery's own
                            addons a headless daemon loads. first_run_windows.node gives file
                            locks their boot identity and private files their owner-only ACLs;
                            hook_job.node holds a command hook in a Job Object (#2073);
                            owned_fs.node binds new files to their directory (#1034)
  orrery-daemon[.exe], claude-sdk-adapter.mjs, plugin-host.mjs
                            only with --rust-daemon: the Rust daemon (incubating flag `rust-daemon`,
                            #2519), which orrery-daemon.mjs hands over to when it is asked for, and
                            the processes that hold the Claude Agent SDK and run plugins for it. No
                            release has them
  workflows/, templates/    the shipped workflows and templates (${ORRERY_RELEASE}/...)
  release-compatibility.json, package.json, LICENSE, orrery-server.json

The archive is deterministic for its inputs: sorted entries, one fixed mtime (the source
commit's), uid/gid 0, and only 0644/0755 modes. The Windows zip is deflated with the same
order, time (to the zip format's two seconds) and modes, recorded as Unix modes. --xz-preset
(9 unless given) trades the tarball's size for time, for local bundles only. Only regular files and directories go in;
tools/deploy/orrery-release.py refuses anything else on the way out.

Signing is not done here: release-server-bundle.yml signs the manifest keylessly
(Sigstore/cosign over GitHub OIDC), and orrery-release.py `stage --bundle` verifies that
signature against the workflow identity it pins before it reads the archive.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import sys
import tarfile
import time
import zipfile

SCHEMA = "orrery-server-bundle/1"
ENTRY = "orrery-daemon.mjs"
# xz's smallest output, and what every release is made with. It costs minutes on a CI runner.
XZ_PRESET = 9
# Each platform's archive format and where its Node runtime lies in the bundle. The two Linux
# bundles differ only in the runtime's architecture and the name: same layout, same tarball.
PLATFORMS = {
    "linux-x64": {"extension": ".tar.xz", "node": "runtime/bin/node"},
    "linux-arm64": {"extension": ".tar.xz", "node": "runtime/bin/node"},
    "win-x64": {"extension": ".zip", "node": "runtime/node.exe"},
}
# The addons the daemon loads on Windows (packages/protocol/src/first-run-windows.ts), as
# tools/packaged-windows/server-native-files.js builds them.
NATIVE_FILES = ("first_run_windows.node", "hook_job.node", "owned_fs.node")
NATIVE_DIR = "native/diagnostics/win32-x64"
PLATFORM = "linux-x64"
NODE = PLATFORMS[PLATFORM]["node"]
REPO = Path(__file__).resolve().parents[2]


def names(version, platform=PLATFORM):
    stem = f"orrery-server-{version}-{platform}"
    return stem, stem + PLATFORMS[platform]["extension"], stem + ".manifest.json"


def node_licence(node, platform):
    """Node's LICENSE: beside bin/ in the Linux tarball, beside node.exe in the Windows zip."""
    return node.resolve().parent / "LICENSE" if platform == "win-x64" else node.resolve().parent.parent / "LICENSE"


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def is_x64_dll(path):
    """A PE32+ x64 DLL by its headers: never another architecture's addon, or a build's leftovers."""
    data = path.read_bytes()
    if len(data) < 128 or data[:2] != b"MZ":
        return False
    pe = int.from_bytes(data[0x3c:0x40], "little")
    return (64 <= pe <= len(data) - 26 and data[pe:pe + 4] == b"PE\0\0"
            and data[pe + 4:pe + 6] == b"\x64\x86" and bool(data[pe + 23] & 0x20)
            and data[pe + 24:pe + 26] == b"\x0b\x02")


def is_program_for(path, platform):
    """Whether a file is a program for a bundle's platform, by its own header."""
    with path.open("rb") as stream:
        data = stream.read(4096)
    if platform == "win-x64":
        pe = int.from_bytes(data[0x3C:0x40], "little")
        return data[:2] == b"MZ" and data[pe:pe + 4] == b"PE\0\0" and data[pe + 4:pe + 6] == b"\x64\x86"
    machine = {"linux-x64": 0x3E, "linux-arm64": 0xB7}[platform]
    return data[:5] == b"\x7fELF\x02" and int.from_bytes(data[18:20], "little") == machine


def collect(version, sha, node, daemon_dir, node_version, platform=PLATFORM, native_dir=None, rust_daemon=False):
    """(archive path, source path or bytes, executable) for every file, sorted."""
    files = {}

    def add(target, source, executable=False):
        if target in files:
            raise RuntimeError(f"duplicate bundle path {target}")
        files[target] = (source, executable)

    add(ENTRY, daemon_dir / "orrery-daemon.mjs")
    add("native-io-worker.js", daemon_dir / "native-io-worker.js")
    add("claude-pre-tool-hook.mjs", daemon_dir / "claude-pre-tool-hook.mjs")
    add("scripted-agent/main.js", daemon_dir / "scripted-agent" / "main.js")
    if rust_daemon:
        program = "orrery-daemon.exe" if platform == "win-x64" else "orrery-daemon"
        if not (daemon_dir / program).is_file():
            raise RuntimeError(f"--rust-daemon: build-daemon.js was given no Rust daemon ({daemon_dir / program})")
        if not is_program_for(daemon_dir / program, platform):
            raise RuntimeError(f"{daemon_dir / program} is not a program for {platform}")
        add(program, daemon_dir / program, True)
        for name in ("claude-sdk-adapter.mjs", "plugin-host.mjs"):
            add(name, daemon_dir / name)
    runtime = PLATFORMS[platform]["node"]
    add(runtime, node, True)
    licence = node_licence(node, platform)
    if not licence.is_file():
        raise RuntimeError(f"Node's LICENSE is not beside its runtime ({licence})")
    add("runtime/LICENSE", licence)
    if (platform == "win-x64") != (native_dir is not None):
        raise RuntimeError("--native-dir is required for win-x64, and only for it")
    if native_dir is not None:
        for name in NATIVE_FILES:
            if not (native_dir / name).is_file():
                raise RuntimeError(f"missing native file {native_dir / name}")
            if not is_x64_dll(native_dir / name):
                raise RuntimeError(f"{native_dir / name} is not a Windows x64 addon")
            add(f"{NATIVE_DIR}/{name}", native_dir / name)
    for tree, pattern in (("workflows", "*.yaml"), ("templates", "*.md")):
        found = sorted(path for path in (REPO / tree).rglob(pattern) if path.is_file())
        if not found:
            raise RuntimeError(f"no shipped {tree}")
        for path in found:
            add(path.relative_to(REPO).as_posix(), path)
    add("release-compatibility.json", REPO / "release-compatibility.json")
    add("LICENSE", REPO / "LICENSE")
    # The two `.js` programs beside the entry are ESM whatever lies above the release directory.
    add("package.json", json.dumps({"name": "orrery-server", "version": version, "private": True,
                                    "type": "module"}, indent=2).encode() + b"\n")
    add("orrery-server.json", json.dumps({"schema": SCHEMA, "version": version, "sourceSha": sha,
                                        "platform": platform, "entry": ENTRY, "node": runtime,
                                        "nodeVersion": node_version}, indent=2).encode() + b"\n")
    for target, (source, _) in files.items():
        if isinstance(source, Path) and not source.is_file():
            raise RuntimeError(f"missing bundle input {source} (for {target})")
    return sorted(files.items())


def write_tar(archive, stem, directories, entries, mtime, preset=XZ_PRESET):
    def info(name, size=0, directory=False, executable=False):
        member = tarfile.TarInfo(f"{stem}/{name}" if name else stem)
        member.type = tarfile.DIRTYPE if directory else tarfile.REGTYPE
        member.mode = 0o755 if directory or executable else 0o644
        member.size = size
        member.mtime = mtime
        member.uid = member.gid = 0
        member.uname = member.gname = ""
        return member

    # xz through the stdlib: the host that unpacks this has Python 3 and nothing else.
    with tarfile.open(archive, "w:xz", format=tarfile.PAX_FORMAT, preset=preset) as tar:
        tar.addfile(info("", directory=True))
        for directory in directories:
            tar.addfile(info(directory, directory=True))
        for target, (source, executable) in entries:
            data = source if isinstance(source, bytes) else source.read_bytes()
            tar.addfile(info(target, len(data), executable=executable), io.BytesIO(data))


def write_zip(archive, stem, directories, entries, mtime):
    # A zip holds local time from 1980 on, in two-second steps; the source commit's UTC time is it.
    stamp = time.gmtime(max(mtime, 315532800))[:6]

    def info(name, directory=False, executable=False):
        member = zipfile.ZipInfo(f"{stem}/{name}/" if directory and name else f"{stem}/" if directory else f"{stem}/{name}",
                                 stamp)
        member.create_system = 3  # Unix, so the modes below are what a reader sees
        mode = 0o40755 if directory else (0o100755 if executable else 0o100644)
        member.external_attr = (mode << 16) | (0x10 if directory else 0)
        member.compress_type = zipfile.ZIP_STORED if directory else zipfile.ZIP_DEFLATED
        return member

    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr(info("", directory=True), b"")
        for directory in directories:
            bundle.writestr(info(directory, directory=True), b"")
        for target, (source, executable) in entries:
            data = source if isinstance(source, bytes) else source.read_bytes()
            bundle.writestr(info(target, executable=executable), data, compresslevel=9)


def assemble(version, sha, node, daemon_dir, out, mtime, node_version, platform=PLATFORM, native_dir=None,
             rust_daemon=False, xz_preset=XZ_PRESET):
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", version):
        raise RuntimeError("version must be semver")
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise RuntimeError("sha must be a 40-hex commit")
    if not re.fullmatch(r"v\d+\.\d+\.\d+", node_version):
        raise RuntimeError("node version must look like vX.Y.Z")
    if platform not in PLATFORMS:
        raise RuntimeError(f"platform must be one of {', '.join(PLATFORMS)}")
    stem, archive_name, manifest_name = names(version, platform)
    out.mkdir(parents=True, exist_ok=True)
    archive = out / archive_name
    entries = collect(version, sha, node, daemon_dir, node_version, platform, native_dir, rust_daemon)
    directories = sorted({"/".join(target.split("/")[:i]) for target, _ in entries
                          for i in range(1, target.count("/") + 1)})

    if platform == "win-x64":
        write_zip(archive, stem, directories, entries, mtime)
    else:
        write_tar(archive, stem, directories, entries, mtime, xz_preset)
    compatibility = json.loads((REPO / "release-compatibility.json").read_text())
    manifest = {
        "schema": SCHEMA,
        "name": "orrery-server",
        "version": version,
        "sourceSha": sha,
        "platform": platform,
        "archive": {"name": archive_name, "sha256": sha256(archive), "size": archive.stat().st_size},
        "root": stem,
        "entry": ENTRY,
        "node": {"path": PLATFORMS[platform]["node"], "version": node_version},
        "compatibility": compatibility,
    }
    (out / manifest_name).write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="action", required=True)
    build = sub.add_parser("assemble")
    build.add_argument("--platform", choices=sorted(PLATFORMS), default=PLATFORM)
    build.add_argument("--version", required=True)
    build.add_argument("--sha", required=True)
    build.add_argument("--node", required=True, type=Path)
    build.add_argument("--node-version", required=True)
    build.add_argument("--daemon-dir", required=True, type=Path)
    build.add_argument("--native-dir", type=Path)
    build.add_argument("--rust-daemon", action="store_true")
    # Only a throwaway local bundle should lower this: a release is assembled at the default.
    build.add_argument("--xz-preset", type=int, choices=range(10), default=XZ_PRESET)
    build.add_argument("--out", required=True, type=Path)
    build.add_argument("--mtime", type=int, default=int(os.environ.get("SOURCE_DATE_EPOCH", "0")))
    options = parser.parse_args()
    manifest = assemble(options.version, options.sha, options.node, options.daemon_dir,
                        options.out, options.mtime, options.node_version, options.platform,
                        options.native_dir, options.rust_daemon, options.xz_preset)
    print(json.dumps(manifest["archive"]))


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(f"server-bundle: {error}", file=sys.stderr)
        sys.exit(1)
