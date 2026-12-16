#!/usr/bin/env python3
"""Verify the Orrery server bundle and lay it out for the image (#1859). No third-party modules.

Runs in the Dockerfile's `verify` stage, with no network, before a single byte of the bundle
reaches the final image:

  verify-bundle.py --bundle DIR --adapter orrery-release.py --arch amd64|arm64 --version X.Y.Z
                   --revision SHA --source-date-epoch N --created ISO --trust signed|unsigned-dev --out OUT

`signed` (the default, and the only mode a published image uses): DIR holds the release's three
signed files for the target platform (orrery-server-X.Y.Z-linux-x64.tar.xz or -linux-arm64, its
manifest and the manifest's Sigstore bundle), plus the pinned cosign for the build machine under
its release asset name and Sigstore's `trusted_root.json`. The adapter's own offline
verification (#1234) checks them for exactly that platform, named to the adapter on every call
(for_platform): cosign and the trusted root against the digests the adapter pins, the signature
against BUNDLE_SIGNER, then the manifest and the archive's digest. Nothing here relaxes it.

`unsigned-dev`: a locally assembled bundle (tools/deploy/server-bundle.py) with its manifest and
no signature. Only the manifest's archive digest is checked; the image is labelled a development
build. Pull-request CI and contributors use it; a release never does.

Either way the build arguments the image's labels come from must be exactly what the manifest
says (version, commit) and what the archive carries (its one fixed mtime, the commit's time),
so a label cannot claim another release. ORRERY_CREATED is that time in UTC (ISO 8601). OUT receives:

  opt/orrery/                               the archive's files, exactly, with its modes and mtime
  usr/local/share/orrery-image/bundle.sha256   `sha256sum -c` list of every file in /opt/orrery
  usr/local/share/orrery-image/bundle.json     version, commit, platform, trust and file digests
"""
import argparse
import hashlib
import importlib.util
import inspect
import json
import os
from pathlib import Path
import re
import sys
import tarfile
import tempfile
import time

# Docker's TARGETARCH to the server bundle's platform name. Nothing else is architecture-specific.
PLATFORMS = {"amd64": "linux-x64", "arm64": "linux-arm64"}
PRODUCT = "orrery"
PREFIX = "/opt/orrery"
RECORD_DIR = "usr/local/share/orrery-image"
TRUSTS = ("signed", "unsigned-dev")


class Refused(RuntimeError):
    """The bundle, or what the build says about it, does not verify. Nothing is written."""


def load_adapter(path):
    spec = importlib.util.spec_from_file_location("orrery_release", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def stem(version, platform):
    return f"{PRODUCT}-server-{version}-{platform}"


def for_platform(adapter, function, *args, platform):
    """FUNCTION of the adapter (orrery-release.py) for the bundle of PLATFORM, always named.

    The adapter takes the platform as the required keyword `target` (#1858). An adapter from
    before it names every bundle by its module-level BUNDLE_PLATFORM, read when called: that is
    set for the one call and put back, so either adapter checks exactly PLATFORM's files."""
    if "target" in inspect.signature(function).parameters:
        return function(*args, target=platform)
    saved = adapter.BUNDLE_PLATFORM
    adapter.BUNDLE_PLATFORM = platform
    try:
        return function(*args)
    finally:
        adapter.BUNDLE_PLATFORM = saved


def verify_signed(adapter, bundle, version, platform):
    """The adapter's offline `stage --bundle` verification, for PLATFORM."""
    with tempfile.TemporaryDirectory(prefix="orrery-verify-") as cache:
        source = adapter.BundleSource(cache)
        # Explicitly offline: cosign and the trusted root are the carried ones, each by its pin.
        source.pushed = bundle
        try:
            manifest = for_platform(adapter, source.verify_bundle, bundle, version, platform=platform)
        except RuntimeError as error:
            raise Refused(str(error)) from error
    if manifest.get("platform") != platform:
        raise Refused(f"the verified manifest is for {manifest.get('platform')!r}, not {platform}")
    if manifest.get("name") != f"{PRODUCT}-server":
        raise Refused(f"the image takes an {PRODUCT}-server bundle, not {manifest.get('name')!r}")
    return manifest


def verify_unsigned(bundle, version, platform):
    """A development bundle: the manifest must describe exactly this archive."""
    name = stem(version, platform)
    manifest_path, archive = bundle / f"{name}.manifest.json", bundle / f"{name}.tar.xz"
    for path in (manifest_path, archive):
        if path.is_symlink() or not path.is_file():
            raise Refused(f"bundle file missing: {path.name}")
    manifest = json.loads(manifest_path.read_text())
    expected = {"schema": f"{PRODUCT}-server-bundle/1", "name": f"{PRODUCT}-server", "version": version,
                "platform": platform, "root": name, "entry": f"{PRODUCT}-daemon.mjs"}
    for key, value in expected.items():
        if manifest.get(key) != value:
            raise Refused(f"bundle manifest {key} is {manifest.get(key)!r}, expected {value!r}")
    if (manifest.get("node") or {}).get("path") != "runtime/bin/node":
        raise Refused("bundle manifest names an unexpected runtime")
    listed = manifest.get("archive") or {}
    if listed.get("name") != archive.name or listed.get("size") != archive.stat().st_size \
            or listed.get("sha256") != sha256(archive):
        raise Refused("bundle archive does not match its manifest digest")
    return manifest


def check_arguments(manifest, archive, revision, epoch):
    """The labels' build arguments say what the verified bundle says, or the build stops."""
    if manifest.get("sourceSha") != revision:
        raise Refused(f"ORRERY_REVISION {revision} is not the bundle's commit {manifest.get('sourceSha')}")
    with tarfile.open(archive, "r:xz") as tar:
        times = {member.mtime for member in tar.getmembers()}
    if times != {epoch}:
        raise Refused(f"SOURCE_DATE_EPOCH {epoch} is not the bundle's commit time {sorted(times)[:3]}")


def lay_out(adapter, archive, root, out, epoch):
    """Unpack with the adapter's own refusing unpacker, then prove the tree is the archive."""
    target = out / PREFIX.lstrip("/")
    target.mkdir(parents=True)
    adapter.unpack_bundle(archive, root, target)
    digests = {}
    with tarfile.open(archive, "r:xz") as tar:
        for member in tar.getmembers():
            parts = Path(member.name).parts[1:]
            if member.isfile():
                digest = hashlib.sha256()
                with tar.extractfile(member) as stream:
                    for block in iter(lambda: stream.read(1 << 20), b""):
                        digest.update(block)
                digests["/".join(parts)] = digest.hexdigest()
    found = {path.relative_to(target).as_posix(): sha256(path) for path in target.rglob("*") if path.is_file()}
    if found != digests:
        raise Refused("the unpacked tree is not exactly the archive's files")
    # One fixed time for every path, so the layer depends only on the bundle.
    for path in sorted(target.rglob("*"), reverse=True) + [target]:
        os.utime(path, (epoch, epoch), follow_symlinks=False)
    return dict(sorted(digests.items()))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bundle", required=True, type=Path)
    parser.add_argument("--adapter", required=True, type=Path)
    parser.add_argument("--arch", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--source-date-epoch", required=True)
    parser.add_argument("--created", required=True)
    parser.add_argument("--trust", required=True)
    parser.add_argument("--out", required=True, type=Path)
    options = parser.parse_args(argv)

    if options.arch not in PLATFORMS:
        raise Refused(f"no Orrery server bundle for linux/{options.arch}; supported: {', '.join(sorted(PLATFORMS))}")
    if options.trust not in TRUSTS:
        raise Refused(f"ORRERY_BUNDLE_TRUST must be one of {', '.join(TRUSTS)}, not {options.trust!r}")
    if not options.version:
        raise Refused("no ORRERY_VERSION: build with tools/docker/build-image.sh, which reads it from the manifest")
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", options.version):
        raise Refused(f"ORRERY_VERSION {options.version!r} is not a release version")
    if not re.fullmatch(r"[0-9a-f]{40}", options.revision):
        raise Refused("ORRERY_REVISION must be the bundle's 40-hex commit")
    if not re.fullmatch(r"[0-9]+", options.source_date_epoch):
        raise Refused("SOURCE_DATE_EPOCH must be the bundle's commit time in seconds")
    epoch = int(options.source_date_epoch)
    created = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(epoch))
    if options.created != created:
        raise Refused(f"ORRERY_CREATED {options.created!r} is not SOURCE_DATE_EPOCH as UTC ({created})")
    bundle = options.bundle.resolve()
    platform = PLATFORMS[options.arch]
    name = stem(options.version, platform)
    if not (bundle / f"{name}.manifest.json").is_file():
        raise Refused(f"no {name} bundle in the `bundle` build context; pass --build-context bundle=DIR "
                      "(tools/docker/build-image.sh does)")
    if options.out.exists() and any(options.out.iterdir()):
        raise Refused(f"{options.out} is not empty")

    adapter = load_adapter(options.adapter)
    manifest = (verify_signed(adapter, bundle, options.version, platform) if options.trust == "signed"
                else verify_unsigned(bundle, options.version, platform))
    archive = bundle / f"{name}.tar.xz"
    check_arguments(manifest, archive, options.revision, epoch)
    files = lay_out(adapter, archive, name, options.out, epoch)

    record = options.out / RECORD_DIR
    record.mkdir(parents=True)
    (record / "bundle.sha256").write_text("".join(f"{digest}  {PREFIX}/{path}\n" for path, digest in files.items()))
    (record / "bundle.json").write_text(json.dumps({
        "version": options.version,
        "sourceSha": options.revision,
        "platform": platform,
        "trust": options.trust,
        "archive": {"name": archive.name, "sha256": manifest["archive"]["sha256"]},
        "manifestSha256": sha256(bundle / f"{name}.manifest.json"),
        "files": files,
    }, indent=2, sort_keys=True) + "\n")
    for path in (record / "bundle.sha256", record / "bundle.json", record):
        os.utime(path, (epoch, epoch))
    print(f"verify-bundle: {options.trust} {name} ({len(files)} files) -> {PREFIX}")


if __name__ == "__main__":
    try:
        main()
    except Refused as error:
        print(f"verify-bundle: refused: {error}", file=sys.stderr)
        sys.exit(1)
