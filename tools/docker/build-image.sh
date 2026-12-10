#!/usr/bin/env bash
# Build the Orrery server image (docker/server/Dockerfile, #1859) from a server bundle.
#
#   tools/docker/build-image.sh --release X.Y.Z      [options] [-- buildx options]
#   tools/docker/build-image.sh --signed DIR         [options] [-- buildx options]
#   tools/docker/build-image.sh --unsigned-dev DIR   [options] [-- buildx options]
#   tools/docker/build-image.sh --unsigned-dev --from-checkout [options] [-- buildx options]
#
#   --release X.Y.Z   the published release's signed linux-x64 bundle, fetched and verified
#   --signed DIR      the signed bundle files already in DIR (one or both of linux-x64 and
#                     linux-arm64), as the release workflow produces them
#   --unsigned-dev DIR  a bundle tools/deploy/server-bundle.py assembled locally, unsigned; the
#                     image is labelled a development build (bundle-trust=unsigned-dev) and
#                     tagged X.Y.Z-dev. Never published.
#   --from-checkout   with --unsigned-dev and no DIR: assemble that bundle from this checkout
#                     first, as release-server-bundle.yml's build job does (needs Node 24, pnpm)
#   --tag NAME        the image name (default orrery-server:X.Y.Z, or orrery-server:X.Y.Z-dev)
#   --platform LIST   Docker platforms to build (default: this machine's)
#   --stage DIR       stage the build context into DIR (new) and keep it; default a temporary one
#
# Everything after `--` goes to `docker buildx build` as is. Without an --output, --push or
# --load there, the image is loaded into the local Docker with timestamps rewritten to
# SOURCE_DATE_EPOCH (reproducible: same inputs, same image digest). The build summary (image
# id and size) is printed last and, under GitHub Actions, appended to the step summary.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
kind=""
source=""
from_checkout=0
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
fi

scratch=$(mktemp -d "${TMPDIR:-/tmp}/orrery-image.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
[ -n "$stage" ] || stage="$scratch/context"

case "$(uname -m)" in
  x86_64) host_bundle=linux-x64; host_platform=linux/amd64 ;;
  aarch64|arm64) host_bundle=linux-arm64; host_platform=linux/arm64 ;;
  *) die "no Orrery server bundle for $(uname -m)" ;;
esac

if [ "$from_checkout" = 1 ]; then
  # release-server-bundle.yml's build job, against this working tree.
  (
    cd "$repo"
    sha=$(git rev-parse HEAD)
    version=$(node -p 'require("./package.json").version')
    pnpm install --frozen-lockfile
    pnpm exec tsc -b tsconfig.build.json
    node packages/app/scripts/build-daemon.js --outfile "$scratch/daemon/orrery-daemon.mjs" --server
    SOURCE_DATE_EPOCH=$(git log -1 --format=%ct HEAD) python3 tools/deploy/server-bundle.py assemble \
      --platform "$host_bundle" --version "$version" --sha "$sha" --node "$(command -v node)" \
      --node-version "$(node --version)" --daemon-dir "$scratch/daemon" --out "$scratch/bundle"
  ) >&2
  source="$scratch/bundle"
fi

case "$kind" in
  release) args=$(python3 -I "$repo/tools/docker/stage-bundle.py" --out "$stage" --release "$source") ;;
  signed) args=$(python3 -I "$repo/tools/docker/stage-bundle.py" --out "$stage" --signed "$source") ;;
  unsigned-dev) args=$(python3 -I "$repo/tools/docker/stage-bundle.py" --out "$stage" --unsigned-dev "$source") ;;
esac
value() { printf '%s\n' "$args" | sed -n "s/^$1=//p"; }
version=$(value ORRERY_VERSION)
[ -n "$platforms" ] || platforms=$host_platform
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
for arg in "${extra[@]}"; do
  case "$arg" in --output*|-o|--push|--load) output=() ;; esac
done

build=(docker buildx build
  --file "$repo/docker/server/Dockerfile"
  --build-context "bundle=$stage"
  --platform "$platforms"
  --tag "$tag"
  --iidfile "$scratch/iid")
for name in ORRERY_VERSION ORRERY_REVISION SOURCE_DATE_EPOCH ORRERY_CREATED ORRERY_BUNDLE_TRUST; do
  build+=(--build-arg "$name=$(value "$name")")
done
"${build[@]}" "${output[@]}" "${extra[@]}" "$repo" >&2

id=$(cat "$scratch/iid")
summary="Built $tag ($(value ORRERY_BUNDLE_TRUST) bundle $version at $(value ORRERY_REVISION), $platforms): $id"
if docker image inspect "$tag" >/dev/null 2>&1; then
  size=$(docker image inspect --format '{{.Size}}' "$tag")
  summary="$summary, $((size / 1024 / 1024)) MiB"
fi
echo "$summary"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then echo "$summary" >> "$GITHUB_STEP_SUMMARY"; fi
