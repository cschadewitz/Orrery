#!/usr/bin/env python3
"""Check that a published server image holds exactly its release's signed bundle (#1865). Stdlib only.

  check-image-bundle.py --image REF --platform linux/amd64|linux/arm64 --bundles DIR --version X.Y.Z

DIR holds the release's recorded bundle files (release-image.sh fetch: each checked against the
release's record, whose signature the image build verified against BUNDLE_SIGNER). For the
platform's bundle this checks, without running anything in the image:

  - the archive is the one its manifest names (SHA-256);
  - /opt/orrery in the image (read with `docker cp`) has exactly the archive's regular files, each
    with the archive's bytes, and nothing else;
  - the image's /usr/local/share/orrery-image/bundle.json says it was built from exactly that
    signed manifest (manifestSha256), for this version and platform, with trust `signed`.

Exit status 0 only when all of that holds.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile

BUNDLE_PLATFORMS = {"linux/amd64": "linux-x64", "linux/arm64": "linux-arm64"}
RECORD = "/usr/local/share/orrery-image/bundle.json"


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def tar_files(tar, strip):
    """Regular files of an open tar, by path below STRIP/, with their SHA-256."""
    files = {}
    for member in tar.getmembers():
        if not member.isfile():
            continue
        name = member.name.removeprefix("./")
        if not name.startswith(strip + "/"):
            raise RuntimeError(f"{name} is outside {strip}/")
        files[name[len(strip) + 1:]] = sha256(tar.extractfile(member).read())
    return files


def docker_cp(container, path):
    result = subprocess.run(["docker", "cp", f"{container}:{path}", "-"], capture_output=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(f"docker cp {path}: {result.stderr.decode(errors='replace').strip()}")
    return tarfile.open(fileobj=io.BytesIO(result.stdout))


def check(image, docker_platform, bundles, version):
    target = BUNDLE_PLATFORMS[docker_platform]
    stem = f"orrery-server-{version}-{target}"
    manifest_path = bundles / f"{stem}.manifest.json"
    archive_path = bundles / f"{stem}.tar.xz"
    manifest_bytes = manifest_path.read_bytes()
    manifest = json.loads(manifest_bytes)
    if manifest.get("platform") != target or manifest.get("version") != version or manifest.get("root") != stem:
        raise RuntimeError(f"{manifest_path.name} is not the {target} bundle of v{version}")
    archive = archive_path.read_bytes()
    if sha256(archive) != manifest["archive"]["sha256"]:
        raise RuntimeError(f"{archive_path.name} is not the archive its manifest names")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:xz") as tar:
        want = tar_files(tar, stem)

    created = subprocess.run(["docker", "create", "--platform", docker_platform, image], capture_output=True,
                             text=True, check=False)
    if created.returncode != 0:
        raise RuntimeError(f"docker create {image}: {created.stderr.strip()}")
    container = created.stdout.strip()
    try:
        with docker_cp(container, "/opt/orrery") as tar:
            have = tar_files(tar, "orrery")
        with docker_cp(container, RECORD) as tar:
            record = json.loads(tar.extractfile(tar.getmember("bundle.json")).read())
    finally:
        subprocess.run(["docker", "rm", "-f", container], capture_output=True, check=False)

    missing = sorted(set(want) - set(have))
    extra = sorted(set(have) - set(want))
    changed = sorted(path for path in set(want) & set(have) if want[path] != have[path])
    problems = []
    if missing:
        problems.append(f"missing from /opt/orrery: {', '.join(missing[:5])}")
    if extra:
        problems.append(f"not in the bundle: {', '.join(extra[:5])}")
    if changed:
        problems.append(f"different bytes: {', '.join(changed[:5])}")
    expected = {"manifestSha256": sha256(manifest_bytes), "trust": "signed", "version": version, "platform": target}
    for key, value in expected.items():
        if record.get(key) != value:
            problems.append(f"{RECORD} {key} is {record.get(key)!r}, not {value!r}")
    if problems:
        raise RuntimeError("; ".join(problems))
    return f"{image} ({docker_platform}): /opt/orrery is exactly {archive_path.name} ({len(want)} files), " \
           f"built from manifest sha256:{expected['manifestSha256']}"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--image", required=True)
    parser.add_argument("--platform", required=True, choices=sorted(BUNDLE_PLATFORMS))
    parser.add_argument("--bundles", required=True, type=Path)
    parser.add_argument("--version", required=True)
    options = parser.parse_args(argv)
    try:
        print(check(options.image, options.platform, options.bundles, options.version))
    except (RuntimeError, OSError, KeyError, ValueError, tarfile.TarError) as error:
        print(f"::error::check-image-bundle: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
