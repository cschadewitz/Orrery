#!/usr/bin/env python3
"""Stage the server bundle as the Orrery image's `bundle` build context (#1859). Stdlib only.

  stage-bundle.py --out NEW_DIR --release X.Y.Z [--cache DIR]
  stage-bundle.py --out NEW_DIR --signed DIR [--cache DIR]
  stage-bundle.py --out NEW_DIR --unsigned-dev DIR

--release   downloads release vX.Y.Z's recorded linux-x64 bundle with tools/deploy/orrery-release.py
            (`fetch-bundle`: the release's own record, then its signature against BUNDLE_SIGNER,
            manifest and archive digest), exactly as a managed server does.
--signed    takes the signed files already in DIR (for example the release workflow's artifact,
            with a linux-arm64 bundle beside the linux-x64 one) as they are; the build verifies them.
--unsigned-dev  takes a bundle tools/deploy/server-bundle.py assembled locally, unsigned.

For the two signed kinds NEW_DIR also gets what the build's offline verification needs: the
pinned cosign for this machine (by the adapter's COSIGN_SHA256) and Sigstore's trusted root
(by the adapter's TRUSTED_ROOT_SHA256). The build checks both pins again; nothing staged here is
trusted by the image build on its word.

Prints the build arguments, one `NAME=value` per line: ORRERY_VERSION, ORRERY_REVISION,
SOURCE_DATE_EPOCH, ORRERY_CREATED, ORRERY_BUNDLE_TRUST and ORRERY_PLATFORMS (the Docker
platforms the staged bundles cover, comma-separated).
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import sys
import tarfile
import tempfile
import time

REPO = Path(__file__).resolve().parents[2]
ADAPTER = REPO / "tools" / "deploy" / "orrery-release.py"
SIGSTORE_TUF = "https://tuf-repo-cdn.sigstore.dev"
# The server bundle's platform names, to Docker's (the reverse of docker/server/verify-bundle.py).
DOCKER_PLATFORMS = {"linux-x64": "linux/amd64", "linux-arm64": "linux/arm64"}
BUNDLE_FILE = re.compile(r"orrery-server-(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)-(linux-x64|linux-arm64)"
                         r"(\.tar\.xz|\.manifest\.json|\.manifest\.json\.sigstore\.json)")


class Refused(RuntimeError):
    pass


def load_adapter():
    spec = importlib.util.spec_from_file_location("orrery_release", ADAPTER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def copy_bundles(source, out, signed):
    """Every orrery-server linux bundle file in SOURCE, regular files only."""
    wanted = {".tar.xz", ".manifest.json"} | ({".manifest.json.sigstore.json"} if signed else set())
    copied = []
    for path in sorted(source.iterdir()):
        match = BUNDLE_FILE.fullmatch(path.name)
        if not match or match.group(3) not in wanted:
            continue
        if path.is_symlink() or not path.is_file():
            raise Refused(f"{path} is not a regular file")
        shutil.copyfile(path, out / path.name)
        copied.append(path.name)
    if not copied:
        raise Refused(f"no orrery-server linux bundle in {source}")
    return copied


def add_verifier(adapter, out, cache):
    """The pinned cosign for this machine and the pinned Sigstore trusted root, beside the bundle."""
    source = adapter.BundleSource(cache)
    source.root.mkdir(mode=0o700, parents=True, exist_ok=True)
    cosign = source.cosign()
    name, _ = adapter.COSIGN_SHA256[platform.machine()]
    shutil.copyfile(cosign, out / name)
    os.chmod(out / name, 0o755)
    digest = adapter.TRUSTED_ROOT_SHA256[-1]
    root = out / adapter.PUSHED_TRUSTED_ROOT
    adapter.download(f"{SIGSTORE_TUF}/targets/{digest}.{adapter.PUSHED_TRUSTED_ROOT}", root, adapter.TRUSTED_ROOT_MAX)
    if sha256(root) != digest:
        raise Refused("Sigstore's trusted root is not the one the adapter pins")


def build_arguments(out, trust):
    """What the staged manifests say, which the build checks again against what it verified."""
    found = {}
    for path in sorted(out.glob("orrery-server-*.manifest.json")):
        manifest = json.loads(path.read_text())
        found[manifest.get("platform")] = manifest
    if not found or not set(found) <= set(DOCKER_PLATFORMS):
        raise Refused(f"staged bundles are for {sorted(found)}, not {sorted(DOCKER_PLATFORMS)}")
    versions = {(m.get("version"), m.get("sourceSha")) for m in found.values()}
    if len(versions) != 1:
        raise Refused(f"staged bundles disagree on version and commit: {sorted(versions)}")
    (version, revision), = versions
    epochs = set()
    for manifest in found.values():
        with tarfile.open(out / manifest["archive"]["name"], "r:xz") as tar:
            epochs |= {member.mtime for member in tar.getmembers()}
    if len(epochs) != 1:
        raise Refused(f"staged archives carry more than one time: {sorted(epochs)[:3]}")
    epoch, = epochs
    return {
        "ORRERY_VERSION": version,
        "ORRERY_REVISION": revision,
        "SOURCE_DATE_EPOCH": str(epoch),
        "ORRERY_CREATED": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(epoch)),
        "ORRERY_BUNDLE_TRUST": trust,
        "ORRERY_PLATFORMS": ",".join(DOCKER_PLATFORMS[p] for p in sorted(found)),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--cache", type=Path)
    kind = parser.add_mutually_exclusive_group(required=True)
    kind.add_argument("--release")
    kind.add_argument("--signed", type=Path)
    kind.add_argument("--unsigned-dev", type=Path)
    options = parser.parse_args(argv)
    adapter = load_adapter()
    options.out.mkdir(mode=0o755)
    with tempfile.TemporaryDirectory(prefix="orrery-stage-") as scratch:
        cache = options.cache or Path(scratch) / "cache"
        if options.release is not None:
            version = adapter.bundle_version(options.release)
            source = adapter.BundleSource(cache)
            source.root.mkdir(mode=0o700, parents=True, exist_ok=True)
            source.fetch_bundle(version, options.out)
            source.verify_bundle(options.out, version)
        elif options.signed is not None:
            copy_bundles(options.signed, options.out, signed=True)
        else:
            copy_bundles(options.unsigned_dev, options.out, signed=False)
        if options.unsigned_dev is None:
            add_verifier(adapter, options.out, cache)
    trust = "unsigned-dev" if options.unsigned_dev is not None else "signed"
    for name, value in build_arguments(options.out, trust).items():
        print(f"{name}={value}")


if __name__ == "__main__":
    try:
        main()
    except (Refused, RuntimeError) as error:
        print(f"stage-bundle: {error}", file=sys.stderr)
        sys.exit(1)
