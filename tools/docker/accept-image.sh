#!/usr/bin/env bash
# Acceptance of a published Orrery server image on this machine's architecture (#1869), run by
# Release (accept image), release-accept-image.yml, on a fresh GitHub-hosted runner. It runs the
# commands the user guide gives (Orrery-Docs, guides/docker.mdx), with the hardened compose files
# of the release's own tag, against the image pulled by digest:
#
#   tools/docker/accept-image.sh --image REF --compose DIR --out FILE
#                                [--previous REF --previous-compose DIR]
#
#   --image             the image under test (the release run passes it by digest, already
#                       pulled and verified)
#   --compose           that release's docker/server folder (its tag's compose files)
#   --previous          the previous published final's accepted image: the upgrade
#                       starts on it, with --previous-compose (its own tag's docker/server)
#   --out               a JSON file with what was checked (the evidence's per-architecture part)
#
# Steps, each failing the run:
#
#   upgrade   (with --previous) the previous image runs the guide's quickstart on fresh volumes,
#             issues a credential and keeps a scripted demo workspace; then the new image starts
#             on the same volumes. If it refuses with CARRYOVER_REQUIRED, the guide's
#             `orrery store carry-forward` runs once, and its backup must exist. The credential
#             issued before must still answer through the HTTPS route, and the demo's run must
#             still be listed.
#   start     `docker compose up -d --wait` with compose.yaml, the Caddy sidecar (a test CA for
#             orrery.test on a local port) and, on an AppArmor host, compose.apparmor.yaml; the
#             container is healthy and publishes no port.
#   quickstart  the scripted demo, a client credential (`auth issue … | tail -n 1`), and `hello`
#             and `runs.list` with it through the HTTPS route; none without it.
#   older     (with --previous) the previous image against the store the new one left: when the
#             store format changed it must refuse before writing anything (the store's bytes
#             are unchanged); when the format is the same it must open it in place.
#
# Every container and volume it makes is removed at the end, unless ORRERY_ACCEPT_KEEP=1.
set -euo pipefail

image="" compose="" previous="" previous_compose="" out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --image) image=$2; shift 2 ;;
    --compose) compose=$2; shift 2 ;;
    --previous) previous=$2; shift 2 ;;
    --previous-compose) previous_compose=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    *) echo "accept-image: unknown argument $1" >&2; exit 2 ;;
  esac
done
[[ -n "$image" && -f "$compose/compose.yaml" && -n "$out" ]] ||
  { echo "usage: accept-image.sh --image REF --compose DIR --out FILE [--previous REF --previous-compose DIR]" >&2; exit 2; }
if [[ -n "$previous" ]]; then
  [[ -f "$previous_compose/compose.yaml" ]] ||
    { echo "accept-image: --previous needs --previous-compose, its docker/server folder" >&2; exit 2; }
fi

say() { echo "accept-image: $*" >&2; }
fail() { echo "::error::accept-image: $*" >&2; exit 1; }
results="[]"
passed() { # name, detail
  results=$(jq --arg n "$1" --arg d "$2" '. + [{name: $n, ok: true, detail: $d}]' <<<"$results")
  say "PASS  $1: $2"
}

work=$(mktemp -d)
host=orrery.test
port=18443
url="https://$host:$port"

# One copy of each docker/server folder, so certificates and overrides never touch a checkout.
project() { # SOURCE NAME: a copy of SOURCE with the test certificate and the local port
  local dir="$work/$2"
  cp -a "$1" "$dir"
  mkdir -p "$dir/caddy/certs"
  cp "$work/pki/cert.pem" "$work/pki/key.pem" "$dir/caddy/certs/"
  chmod 0644 "$dir/caddy/certs/key.pem"
  # A free local port instead of 443, as tools/docker/hardening-check.mjs does.
  printf 'services:\n  caddy:\n    ports: !override\n      - "127.0.0.1:%s:443"\n' "$port" >"$dir/compose.accept-port.yaml"
  echo "$dir"
}
mkdir -p "$work/pki"
(
  cd "$work/pki"
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
    -subj "/CN=Orrery acceptance test CA" -keyout ca.key -out ca.pem 2>/dev/null
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=$host" \
    -keyout key.pem -out server.csr 2>/dev/null
  printf 'subjectAltName=DNS:%s\n' "$host" >ext
  openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile ext -out cert.pem 2>/dev/null
)

apparmor=no
if [[ "$(cat /sys/module/apparmor/parameters/enabled 2>/dev/null)" == Y ]]; then apparmor=yes; fi
# The files the guide names for this host: compose.yaml, the Caddy sidecar, and AppArmor where
# the host has it (the profile is loaded from the same folder first).
files() { # DIR
  local args=(-f compose.yaml -f compose.caddy.yaml)
  if [[ "$apparmor" == yes && -f "$1/compose.apparmor.yaml" ]]; then
    sudo apparmor_parser -r -W "$1/apparmor/orrery-server" >&2
    args+=(-f compose.apparmor.yaml)
  fi
  args+=(-f compose.accept-port.yaml)
  printf '%s\n' "${args[@]}"
}
dc() { # DIR IMAGE compose-args...: docker compose in DIR with that image
  local dir=$1 img=$2; shift 2
  local args
  mapfile -t args < <(files "$dir")
  (cd "$dir" && ORRERY_IMAGE="$img" ORRERY_HOSTNAME="$host" docker compose "${args[@]}" "$@")
}
up() { # DIR IMAGE: the guide's `docker compose up -d --wait`, bounded
  dc "$1" "$2" up -d --wait --wait-timeout 240 >&2
}
cleanup() {
  if [[ "${ORRERY_ACCEPT_KEEP:-}" == 1 ]]; then say "kept the compose project and $work"; return; fi
  local dir
  for dir in "$work/new" "$work/previous"; do
    [[ -d "$dir" ]] && dc "$dir" "$image" down -v --remove-orphans >/dev/null 2>&1 || true
  done
  rm -rf "$work"
}
trap cleanup EXIT

# The guide's HTTPS check, with the test CA and the test name on the local port.
rpc() { # TOKEN_FILE METHOD PARAMS: prints the body, then the status code on its own line
  local auth=()
  [[ -z "$1" ]] || auth=(-H "Authorization: Bearer $(cat "$1")")
  curl -sS --noproxy '*' --cacert "$work/pki/ca.pem" --resolve "$host:$port:127.0.0.1" -w '\n%{http_code}' \
    "${auth[@]}" --data-binary "{\"kind\":\"request\",\"id\":1,\"method\":\"$2\",\"params\":$3}" "$url/rpc"
}
hello='{"client":"orrery-acceptance","protocol":{"major":2,"minor":0}}'
greets() { # TOKEN_FILE: the daemon answers hello with ok through the HTTPS route
  local r
  r=$(rpc "$1" hello "$hello")
  [[ "$(tail -n1 <<<"$r")" == 200 && "$r" == *'"ok":true'* ]] || fail "hello through $url answered: ${r:0:300}"
}
issue() { # NAME FILE: the guide's credential command
  docker exec orrery orrery auth issue "$1" --preset client --expires-at "$(date -u -d '+30 days' +%Y-%m-%dT%H:%M:%SZ)" |
    tail -n 1 >"$2"
  grep -qE '^[^[:space:]]+$' "$2" || fail "auth issue printed no token"
}
healthy() {
  [[ "$(docker inspect --format '{{.State.Health.Status}}' orrery)" == healthy ]] || fail "the container is not healthy"
  [[ -z "$(docker port orrery)" ]] || fail "the daemon container publishes a port: $(docker port orrery)"
}
# The store's files (storeDir .orrery in the state volume), lock files aside, as one digest.
store_digest() { # IMAGE
  docker run --rm --entrypoint sh -v orrery-state:/var/lib/orrery "$1" -c \
    'cd /var/lib/orrery && find .orrery -type f ! -name "*lock*" -print0 | sort -z | xargs -0 -r sha256sum | sha256sum' |
    cut -d' ' -f1
}
backups() { # IMAGE: the number of entries under format-backups/
  docker run --rm --entrypoint sh -v orrery-state:/var/lib/orrery "$1" -c \
    'ls -A /var/lib/orrery/format-backups 2>/dev/null | wc -l'
}
format_line() { # TEXT KEY: the epoch on `orrery store format`'s KEY line
  awk -v k="$2" 'index($0, k) == 1 { sub(k, ""); print $1; exit }' <<<"$1"
}

new_dir=$(project "$compose" new)
docker image inspect "$image" >/dev/null 2>&1 || fail "$image is not pulled"
arch=$(docker image inspect --format '{{.Architecture}}' "$image")
[[ "$arch" == "$(dpkg --print-architecture)" ]] || fail "$image is $arch on a $(dpkg --print-architecture) machine"
mode=fresh carryover=none older=none before_token=""

if [[ -n "$previous" ]]; then
  mode=upgrade
  prev_dir=$(project "$previous_compose" previous)
  say "upgrade: starting the previous image $previous"
  up "$prev_dir" "$previous"
  healthy
  before_token="$work/before.token"
  issue accept-before "$before_token"
  greets "$before_token"
  docker exec orrery orrery demo --quiet --dir /workspaces/accept-demo >&2
  before_runs=$(docker exec -w /workspaces/accept-demo orrery orrery runs)
  [[ -n "$before_runs" ]] || fail "the previous image's demo left no run"
  dc "$prev_dir" "$previous" down >&2
  backups_before=$(backups "$image")
  say "upgrade: starting $image on the same volumes"
  if ! up "$new_dir" "$image"; then
    docker logs orrery 2>&1 | tail -n 40 >&2
    # Read whole before matching: under pipefail, `| grep -q` can fail the pipeline when grep
    # exits at the first match and the writer gets SIGPIPE.
    grep -qF CARRYOVER_REQUIRED <<<"$(docker logs orrery 2>&1)" || fail "the new image did not start on the previous image's volumes"
    # The guide's carryover, once.
    dc "$new_dir" "$image" stop orrery >&2
    dc "$new_dir" "$image" run --rm --no-deps orrery orrery store carry-forward >&2
    carryover=manual
    up "$new_dir" "$image"
  fi
  if [[ "$(backups "$image")" -gt "$backups_before" && "$carryover" == none ]]; then carryover=entrypoint; fi
  [[ "$carryover" == none || "$(backups "$image")" -gt "$backups_before" ]] || fail "carryover ran without a backup in format-backups/"
  # The demo workspace has its own store, carried the same way when its format changed.
  if ! docker exec -w /workspaces/accept-demo orrery orrery store format >/dev/null 2>&1; then
    docker exec -w /workspaces/accept-demo orrery orrery store carry-forward >&2
  fi
  after_runs=$(docker exec -w /workspaces/accept-demo orrery orrery runs)
  first=$(head -n1 <<<"$before_runs" | awk '{print $1}')
  grep -qF "$first" <<<"$after_runs" || fail "the demo's run ($first) is not listed after the upgrade"
  greets "$before_token"
  credentials=$(docker exec orrery orrery auth list) || fail "auth list failed after the upgrade"
  grep -qF accept-before <<<"$credentials" || fail "the credential issued before the upgrade is gone"
  passed upgrade "from $previous: credential and demo run kept; carryover $carryover"
else
  say "start: $image"
  up "$new_dir" "$image"
fi

healthy
passed start "healthy under the hardened compose with the Caddy sidecar$([[ "$apparmor" == yes ]] && echo ' and AppArmor'), no published port"

docker exec orrery orrery demo --quiet >&2
token="$work/laptop.token"
issue laptop "$token"
r=$(rpc "" hello "$hello")
[[ "$(tail -n1 <<<"$r")" == 401 ]] || fail "hello without a credential answered $(tail -n1 <<<"$r")"
greets "$token"
r=$(rpc "$token" runs.list '{}')
[[ "$(tail -n1 <<<"$r")" == 200 && "$r" == *'"runs":['* ]] || fail "runs.list answered: ${r:0:300}"
passed quickstart "demo; credential; 401 without it, hello and runs.list with it through $url"

if [[ -n "$previous" ]]; then
  dc "$new_dir" "$image" stop >&2
  format=$(dc "$prev_dir" "$previous" run --rm --no-deps orrery orrery store format 2>&1) && status=0 || status=$?
  recorded=$(format_line "$format" "recorded format")
  current=$(format_line "$format" "this Orrery")
  say "older: the store is in format $recorded; the previous image's is $current"
  if [[ -n "$recorded" && "$recorded" == "$current" ]]; then
    [[ "$status" -eq 0 ]] || fail "the previous image refuses a store in its own format: $format"
    older=same-format
    passed older "same store format ($recorded): the previous image opens it in place"
  else
    [[ "$status" -ne 0 && "$format" == *refused* ]] || fail "the previous image does not refuse the newer store: $format"
    before=$(store_digest "$image")
    dc "$prev_dir" "$previous" up -d orrery >&2 || true
    sleep 20
    [[ "$(docker inspect --format '{{.State.Health.Status}}' orrery 2>/dev/null)" != healthy ]] ||
      fail "the previous image's daemon started on the newer store"
    dc "$prev_dir" "$previous" stop orrery >&2 || true
    [[ "$(store_digest "$image")" == "$before" ]] || fail "the previous image changed the newer store"
    older=refused
    passed older "store format $recorded is newer than the previous image's $current: refused, nothing written"
  fi
fi

jq -n --arg image "$image" --arg arch "$arch" --arg mode "$mode" --arg previous "$previous" \
  --arg carryover "$carryover" --arg older "$older" --arg apparmor "$apparmor" --argjson checks "$results" \
  '{image: $image, arch: $arch, mode: $mode, previous: (if $previous == "" then null else $previous end),
    carryover: $carryover, older: $older, apparmor: ($apparmor == "yes"), checks: $checks}' >"$out"
say "accepted $image on $arch ($mode)"
