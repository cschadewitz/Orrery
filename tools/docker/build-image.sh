#!/usr/bin/env bash
# Build the Orrery server image (docker/server/Dockerfile, #1859) from a server bundle.
#
#   tools/docker/build-image.sh --release X.Y.Z      [options] [-- buildx options]
#   tools/docker/build-image.sh --signed DIR         [options] [-- buildx options]
#   tools/docker/build-image.sh --unsigned-dev DIR   [options] [-- buildx options]
#   tools/docker/build-image.sh --unsigned-dev --from-checkout [options] [-- buildx options]
#
#   --release X.Y.Z   the published release's signed bundle for each platform built, fetched
#                     and verified (Linux only: the adapter runs the Linux cosign)
#   --signed DIR      the signed bundle files already in DIR (one or both of linux-x64 and
#                     linux-arm64), as the release workflow produces them
#   --unsigned-dev DIR  a bundle tools/deploy/server-bundle.py assembled locally, unsigned; the
#                     image is labelled a development build (bundle-trust=unsigned-dev) and
#                     tagged X.Y.Z-dev. Never published.
#   --from-checkout   with --unsigned-dev and no DIR: assemble that bundle from this checkout
#                     first, as release-server-bundle.yml's build job does (needs Node 24, pnpm,
#                     and a working tree with no uncommitted change: the labels name HEAD)
#   --rust-daemon FILE  with --from-checkout: carry this build of the Rust daemon too (incubating
#                     flag `rust-daemon`, #2519), which `orrery serve` runs only when it is told to
#   --tag NAME        the image name (default orrery-server:X.Y.Z, or orrery-server:X.Y.Z-dev)
#   --platform LIST   Docker platforms to build (default: this machine's)
#   --stage DIR       stage the build context into DIR (new) and keep it; default a temporary one
#
# What is built is this script's to say: the Dockerfile, the `bundle` build context, the build
# arguments (and so the verification mode and the labels), the platforms and the target stage
# are its own, and no option after `--` may change them. Only these buildx options pass:
#
#   --builder NAME, --no-cache, --pull, --progress MODE, --tag/-t NAME (more names),
#   --push, --load, --output/-o type=docker|image|registry,... (no annotations),
#   --provenance VALUE, --sbom VALUE, --metadata-file FILE
#
# Anything else (--file, --build-arg, --build-context, --platform, --target, --label, a cache
# import, ...) is refused before Docker is called. Without an --output, --push or --load, the
# image is loaded into the local Docker with timestamps rewritten to SOURCE_DATE_EPOCH
# (reproducible: same inputs, same image id).
#
# After the build, the image itself is read back (its labels and
# /usr/local/share/orrery-image/bundle.json, for each platform; a pushed image by its pushed
# digest) and must say the trust, version, commit, platform, protocol and store epoch the staged
# bundle says; only then is the summary printed (and, under GitHub Actions, appended to the step summary).
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
kind=""
source=""
from_checkout=0
rust_daemon=""
tag=""
platforms=""
stage=""
extra=()

die() { echo "build-image: $*" >&2; exit 1; }

while [ "$#" -gt 0 ]; do
  case "$1" in
    --release) kind=release; source=${2:?--release needs a version}; shift 2 ;;
    --signed) kind=signed; source=${2:?--signed needs a directory}; shift 2 ;;
    --unsigned-dev)
      kind=unsigned-dev
      if [ "$#" -gt 1 ] && [ "${2#-}" = "$2" ]; then source=$2; shift 2; else shift; fi ;;
    --from-checkout) from_checkout=1; shift ;;
    --rust-daemon) rust_daemon=$(realpath "${2:?--rust-daemon needs a program}"); shift 2 ;;
    --tag) tag=${2:?--tag needs a name}; shift 2 ;;
    --platform) platforms=${2:?--platform needs a list}; shift 2 ;;
    --stage) stage=${2:?--stage needs a directory}; shift 2 ;;
    --) shift; extra=("$@"); break ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done

[ -n "$kind" ] || die "say where the bundle comes from: --release, --signed or --unsigned-dev"
if [ "$from_checkout" = 1 ]; then
  [ "$kind" = unsigned-dev ] && [ -z "$source" ] || die "--from-checkout goes with --unsigned-dev and no directory"
elif [ -z "$source" ]; then
  die "--$kind needs its version or directory"
elif [ -n "$rust_daemon" ]; then
  die "--rust-daemon goes with --from-checkout: a bundle that is already made has its own programs"
fi

# The buildx options that may follow `--`, checked before anything is staged or built. Each
# either changes nothing about what is built (builder, cache use, progress, more names) or says
# where the result goes; the wrapper's own inputs are never among them.
check_output() {
  local spec=$1
  case ",$spec," in
    *,type=docker,* | *,type=image,* | *,type=registry,*) ;;
    *) die "--output $spec: only type=docker, type=image or type=registry" ;;
  esac
  case "$spec" in
    *annotation*) die "--output $spec: annotations would speak for the image; none pass" ;;
  esac
}
user_metadata=""
passed=()
i=0
while [ "$i" -lt "${#extra[@]}" ]; do
  arg=${extra[$i]}
  value=""
  case "$arg" in
    --builder | --progress | --tag | -t | --provenance | --sbom | --output | -o | --metadata-file)
      [ $((i + 1)) -lt "${#extra[@]}" ] || die "buildx option $arg needs a value"
      i=$((i + 1))
      value=${extra[$i]}
      ;;
    --builder=* | --progress=* | --tag=* | --provenance=* | --sbom=* | --output=* | --metadata-file=*)
      value=${arg#*=}
      arg=${arg%%=*}
      ;;
    --push | --load | --no-cache | --pull) ;;
    *)
      die "buildx option ${arg%%=*} is not one build-image.sh passes on; the Dockerfile, the bundle context," \
        "the build arguments, the platforms and the target are its own (see --help)"
      ;;
  esac
  case "$arg" in
    --output | -o) check_output "$value" ;;
    # Ours is always written (the check reads it); the caller's copy is made from it at the end.
    --metadata-file) user_metadata=$value; i=$((i + 1)); continue ;;
  esac
  passed+=("$arg")
  [ -z "$value" ] || passed+=("$value")
  i=$((i + 1))
done

case "$(uname -m)" in
  x86_64) host_bundle=linux-x64; host_platform=linux/amd64 ;;
  aarch64|arm64) host_bundle=linux-arm64; host_platform=linux/arm64 ;;
  *) die "no Orrery server bundle for $(uname -m)" ;;
esac
[ -n "$platforms" ] || platforms=$host_platform
bundle_platforms=()
for wanted in ${platforms//,/ }; do
  case "$wanted" in
    linux/amd64) bundle_platforms+=(--platform linux-x64) ;;
    linux/arm64) bundle_platforms+=(--platform linux-arm64) ;;
    *) die "no Orrery server bundle for $wanted; supported: linux/amd64, linux/arm64" ;;
  esac
done

scratch=$(mktemp -d "${TMPDIR:-/tmp}/orrery-image.XXXXXX")
cleanup() {
  [ -z "${probe:-}" ] || docker rm -f "$probe" >/dev/null 2>&1 || true
  rm -rf "$scratch"
}
trap cleanup EXIT
[ -n "$stage" ] || stage="$scratch/context"

if [ "$from_checkout" = 1 ]; then
  # The labels name HEAD and its commit time: the tree built must be exactly HEAD's.
  git -C "$repo" diff --quiet HEAD -- ||
    die "--from-checkout builds HEAD's commit, and the working tree has uncommitted changes; commit or stash them"
  # release-server-bundle.yml's build job, against this working tree.
  (
    cd "$repo"
    sha=$(git rev-parse HEAD)
    version=$(node -p 'require("./package.json").version')
    pnpm install --frozen-lockfile
    pnpm exec tsc -b tsconfig.build.json
    # The daemon dashboard's web bundle (#2008): build-daemon.js inlines it and refuses without it.
    pnpm --filter @orrery/dashboard run build
    node packages/app/scripts/build-daemon.js --outfile "$scratch/daemon/orrery-daemon.mjs" --server \
      ${rust_daemon:+--rust-daemon "$rust_daemon"}
    # A bundle for this image only, unpacked again below, so it is compressed fast rather than small.
    SOURCE_DATE_EPOCH=$(git log -1 --format=%ct HEAD) python3 tools/deploy/server-bundle.py assemble --xz-preset 1 \
      --platform "$host_bundle" --version "$version" --sha "$sha" --node "$(command -v node)" \
      --node-version "$(node --version)" --daemon-dir "$scratch/daemon" --out "$scratch/bundle" \
      ${rust_daemon:+--rust-daemon}
  ) >&2
  source="$scratch/bundle"
fi

case "$kind" in
  release) args=$(python3 -I "$repo/tools/docker/stage-bundle.py" --out "$stage" --release "$source" "${bundle_platforms[@]}") ;;
  signed) args=$(python3 -I "$repo/tools/docker/stage-bundle.py" --out "$stage" --signed "$source") ;;
  unsigned-dev) args=$(python3 -I "$repo/tools/docker/stage-bundle.py" --out "$stage" --unsigned-dev "$source") ;;
esac
value() { printf '%s\n' "$args" | sed -n "s/^$1=//p"; }
version=$(value ORRERY_VERSION)
for wanted in ${platforms//,/ }; do
  case ",$(value ORRERY_PLATFORMS)," in
    *",$wanted,"*) ;;
    *) die "no staged bundle for $wanted (staged: $(value ORRERY_PLATFORMS))" ;;
  esac
done
[ -n "$tag" ] || tag="orrery-server:$version$([ "$kind" = unsigned-dev ] && echo -dev || true)"

# Loaded into the local Docker, with every file time clamped to SOURCE_DATE_EPOCH so two builds
# from the same inputs give the same image.
output=(--output "type=docker,name=$tag,rewrite-timestamp=true" --provenance=false)
for arg in "${passed[@]}"; do
  case "$arg" in --output|-o|--push|--load) output=() ;; esac
done

build=(docker buildx build
  --file "$repo/docker/server/Dockerfile"
  --build-context "bundle=$stage"
  --platform "$platforms"
  --tag "$tag"
  --iidfile "$scratch/iid"
  --metadata-file "$scratch/metadata.json")
for name in ORRERY_VERSION ORRERY_REVISION SOURCE_DATE_EPOCH ORRERY_CREATED ORRERY_BUNDLE_TRUST \
    ORRERY_PROTOCOL ORRERY_STORE_EPOCH; do
  build+=(--build-arg "$name=$(value "$name")")
done
"${build[@]}" "${output[@]}" "${passed[@]}" "$repo" >&2

id=$(cat "$scratch/iid")
# What was built, read back from the image: a local one by its id, a pushed one by its digest.
local_image=0
if docker image inspect "$id" >/dev/null 2>&1; then
  local_image=1
  ref=$id
else
  # The first name pushed, without its tag, at the digest the build reported.
  pushed=$(python3 -I -c '
import json, sys
data = json.load(open(sys.argv[1]))
digest = data.get("containerimage.digest", "")
name = data.get("image.name", "").split(",")[0].strip()
head, _, last = name.rpartition("/")
repository = (head + "/" if head else "") + last.split(":")[0]
if digest and last:
    print(f"{repository}@{digest}")
' "$scratch/metadata.json" 2>/dev/null || true)
  [ -n "$pushed" ] || die "the built image is neither loaded here nor pushed (no digest in the build's metadata);" \
    "nothing can check what was built, so nothing is reported"
  ref=$pushed
fi
for wanted in ${platforms//,/ }; do
  probe=$(docker create --platform "$wanted" "$ref" true)
  docker cp "$probe:/usr/local/share/orrery-image/bundle.json" "$scratch/bundle.json" >/dev/null
  docker container inspect --format '{{json .Config.Labels}}' "$probe" > "$scratch/labels.json"
  docker rm -f "$probe" >/dev/null
  probe=""
  case "$wanted" in linux/amd64) bundle_platform=linux-x64 ;; *) bundle_platform=linux-arm64 ;; esac
  python3 -I - "$scratch/bundle.json" "$scratch/labels.json" "$bundle_platform" \
    "$(value ORRERY_BUNDLE_TRUST)" "$version" "$(value ORRERY_REVISION)" "$(value ORRERY_CREATED)" \
    "$(value ORRERY_PROTOCOL)" "$(value ORRERY_STORE_EPOCH)" <<'PY' ||
import json, sys
record_path, labels_path, platform, trust, version, revision, created, protocol, store_epoch = sys.argv[1:]
record = json.load(open(record_path))
labels = json.load(open(labels_path)) or {}
expected = {
    "bundle.json trust": (record.get("trust"), trust),
    "bundle.json version": (record.get("version"), version),
    "bundle.json sourceSha": (record.get("sourceSha"), revision),
    "bundle.json platform": (record.get("platform"), platform),
    "label bundle-trust": (labels.get("io.github.cschadewitz.orrery.bundle-trust"), trust),
    "label version": (labels.get("org.opencontainers.image.version"), version),
    "label revision": (labels.get("org.opencontainers.image.revision"), revision),
    "label created": (labels.get("org.opencontainers.image.created"), created),
    "label protocol": (labels.get("io.github.cschadewitz.orrery.protocol"), protocol),
    "label store-epoch": (labels.get("io.github.cschadewitz.orrery.store-epoch"), store_epoch),
}
wrong = [f"{name} is {found!r}, not {want!r}" for name, (found, want) in expected.items() if found != want]
if wrong:
    print(f"build-image: the built {platform} image does not say what was staged: " + "; ".join(wrong), file=sys.stderr)
    sys.exit(1)
PY
    die "refusing to report the build"
done

[ -z "$user_metadata" ] || cp "$scratch/metadata.json" "$user_metadata"
summary="Built $tag ($(value ORRERY_BUNDLE_TRUST) bundle $version at $(value ORRERY_REVISION), $platforms, checked in the image): $id"
if [ "$local_image" = 1 ]; then
  size=$(docker image inspect --format '{{.Size}}' "$id")
  summary="$summary, $((size / 1024 / 1024)) MiB"
fi
echo "$summary"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then echo "$summary" >> "$GITHUB_STEP_SUMMARY"; fi
