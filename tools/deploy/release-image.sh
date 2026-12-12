#!/usr/bin/env bash
# The server image's release records (#1865): which release an image run builds, the signed
# bundles it builds from, its receipt and record in the release notes, and the check Release
# (publish final) and the tag job make before trusting a record. Release (server image),
# .github/workflows/release-image.yml, and release-attach.sh publish use it.
#
#   release-image.sh target VERSION SHA
#       print id=, kind= (final|prerelease), published= (true|false), action= and platforms=
#       for the one release vVERSION at SHA. action is
#         build  no image record yet, and the release's linux-x64 and linux-arm64 bundles are
#                recorded (a final still a draft, or a published prerelease);
#         tag    a published release whose recorded image still needs its VERSION tag
#                (an rc's at once, a final's once Release (publish final) has published it,
#                unless the final records the drop_image decision of #1869);
#         none   nothing to do (said why on stderr): before IMAGE_FROM, no docker/server at
#                SHA, a bundle not recorded yet, or a final draft already recorded.
#       Fails on a release that is not what the record or bundle needs, or a malformed record.
#   release-image.sh fetch ID VERSION SHA DIR
#       download release ID's recorded linux-x64 and linux-arm64 server bundles (three files
#       each) into DIR, each checked against its record; print bundles= (the two manifests'
#       digests, linux-x64 first), which the receipt commits to
#   release-image.sh receipt ID VERSION SHA INDEX BUNDLES
#       print receipt= (sha256 of the canonical receipt line committing to ID, VERSION, SHA,
#       the index digest and the bundles' manifest digests)
#   release-image.sh record ID VERSION SHA RUN INDEX
#       write <!-- orrery-image-run: RUN sha256:INDEX --> into release ID's notes, re-reading the
#       release first; an identical record is left alone, any other record is never replaced
#   release-image.sh check ID VERSION SHA
#       print index= (empty when the release records no image, which is allowed while the image
#       incubates) after proving the one record: RUN is a successful Release (server image)
#       dispatch from main for vVERSION at SHA whose signing, both clean-runner verifications and
#       receipt job (for exactly this index and the release's recorded bundles) passed
#   release-image.sh recorded ID VERSION SHA
#       print run= and index= of release ID's one image record, unproven (for the run that wrote it)
#   release-image.sh reconcile
#       dispatch release-image.yml for every release from IMAGE_FROM still missing its image (a
#       final draft or published prerelease with both bundles recorded and no image record), and
#       for every release published in the last RECENT_DAYS days with a record, whose tag the
#       run adds if it is missing; never while a run for that version is queued or running
#
# Environment: GH_TOKEN, REPO. Notes go to stderr and the job summary; stdout holds only the
# NAME=value lines a step adds to GITHUB_OUTPUT.
set -euo pipefail
fail() { echo "::error::$*" >&2; exit 1; }
note() { echo "$*" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}" >&2; }
# A release body read from stdin as a PATCH payload. Never `jq --arg`: a final's notes run to
# ~90,000 characters, past Windows' 32,767-character command line ("Argument list too long").
body_json() { jq -Rs '{body: .}'; }
# The image starts with the 0.10 line, the first whose releases carry the linux-arm64 bundle
# (#1858) and docker/server (#1859). Earlier releases are never built, reconciled or gated.
IMAGE_FROM=0.10.0
RECENT_DAYS=7
IMAGE_TOKEN=orrery-image-run
IMAGE_RE='<!-- orrery-image-run: [0-9]+ sha256:[0-9a-f]{64} -->'
# A final published without its image (#1869, release-image-accept.sh drop): never tagged.
DROPPED='<!-- orrery-image-dropped -->'
WORKFLOW=release-image.yml
TITLE="Release (server image)"
SIGN_JOB="sign the image index (keyless, GitHub OIDC)"
VERIFY_JOBS=("verify on a clean runner (linux/amd64)" "verify on a clean runner (linux/arm64)")
# The Linux bundles an image is built from, in receipt order, with their record tokens.
PLATFORMS="linux-x64 linux-arm64"
bundle_token() { if [[ "$1" == linux-x64 ]]; then echo orrery-server-run; else echo "orrery-server-$1-run"; fi; }
bundle_re() { echo "<!-- $(bundle_token "$1"): [0-9]+ sha256:[0-9a-f]{64} sha256:[0-9a-f]{64} sha256:[0-9a-f]{64} -->"; }
bundle_names() {
  local s="orrery-server-$1-$2"
  echo "$s.tar.xz $s.manifest.json $s.manifest.json.sigstore.json"
}
records() { grep -oE "$1" || true; }
count() { grep -c . || true; }

applies() {
  local base=${1%%-*}
  [[ "$(printf '%s\n%s\n' "$IMAGE_FROM" "$base" | sort -V | head -n1)" == "$IMAGE_FROM" ]]
}
# state BODY TOKEN RE: none, one (exactly one well-formed record) or bad.
state() {
  local strict loose
  strict=$(records "$3" <<<"$1" | count)
  loose=$(grep -o -- "$2" <<<"$1" | count)
  if [[ "$loose" -eq 0 ]]; then echo none
  elif [[ "$strict" -eq 1 && "$loose" -eq 1 ]]; then echo one
  else echo bad; fi
}
image_state() { state "$1" "$IMAGE_TOKEN" "$IMAGE_RE"; }
bundle_state() { state "$1" "$(bundle_token "$2")" "$(bundle_re "$2")"; }
# The recorded "RUN archive manifest signature" of bundle PLATFORM in BODY.
bundle_record() { records "$(bundle_re "$2")" <<<"$1" | awk '{print $3, $4, $5, $6}'; }
# The recorded bundles' manifest digests, linux-x64 first.
bundle_manifests() {
  local p out=""
  for p in $PLATFORMS; do out="$out $(bundle_record "$1" "$p" | awk '{print $3}')"; done
  echo "${out# }"
}
image_record() { records "$IMAGE_RE" <<<"$1" | awk '{print $3, $4}'; }
receipt_hash() { # ID VERSION SHA INDEX BUNDLES
  printf 'orrery-image-receipt/1 release=%s version=%s sha=%s index=%s bundles=%s' "$1" "$2" "$3" "$4" "$5" |
    sha256sum | awk '{print "sha256:" $1}'
}
receipt_job() { echo "server image receipt: release $1 v$2 $3 $(receipt_hash "$@")"; }

# release ID SHA VERSION: refuse unless release ID is vVERSION at SHA, a final (draft or
# published) or a published prerelease whose tag points at SHA. Prints its JSON.
release() {
  local id=$1 sha=$2 version=$3 json shape
  json=$(gh api "repos/$REPO/releases/$id") || fail "release $id is gone"
  [[ "$(jq -r '.name' <<<"$json")" == "v$version" ]] || fail "release $id is not named v$version"
  [[ "$(jq -r '.target_commitish' <<<"$json")" == "$sha" ]] || fail "release $id does not target $sha"
  shape=$(jq -r '[.draft, .prerelease] | map(tostring) | join(" ")' <<<"$json")
  if [[ "$version" == *-* ]]; then
    [[ "$shape" == "false true" ]] || fail "release $id (v$version) is not a published prerelease"
  else
    [[ "$shape" == "true false" || "$shape" == "false false" ]] || fail "release $id (v$version) is not a final"
  fi
  if [[ "$shape" == "false "* ]]; then
    [[ "$(gh api "repos/$REPO/git/ref/tags/v$version" --jq .object.sha)" == "$sha" ]] ||
      fail "tag v$version does not point at $sha"
  fi
  echo "$json"
}
version_ok() { [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]]; }

# check_record ID VERSION SHA JSON: the proven index digest, or "" when there is no record.
check_record() {
  local id=$1 version=$2 sha=$3 json=$4 body record run index facts jobs job bundles
  body=$(jq -r '.body // ""' <<<"$json")
  case "$(image_state "$body")" in
    none) return 0 ;;
    bad) fail "release $id has more than one or a malformed server image record; fix it by hand" ;;
  esac
  record=$(image_record "$body")
  run=${record%% *} index=${record#* }
  for p in $PLATFORMS; do
    [[ "$(bundle_state "$body" "$p")" == one ]] || fail "release $id records an image but not its $p server bundle"
  done
  bundles=$(bundle_manifests "$body")
  facts=$(gh api "repos/$REPO/actions/runs/$run") || fail "release $id's server image run $run cannot be read"
  [[ "$(jq -r '[.path, .repository.full_name, .head_repository.full_name, .event, .head_branch, .status, .conclusion, .display_title] | join("|")' <<<"$facts")" == \
    ".github/workflows/$WORKFLOW|$REPO|$REPO|workflow_dispatch|main|completed|success|$TITLE v$version at $sha" ]] ||
    fail "release $id's server image run $run is not a successful $TITLE dispatch from main for v$version at $sha"
  jobs=$(gh api --paginate "repos/$REPO/actions/runs/$run/jobs?per_page=100" \
    --jq '.jobs[] | select(.conclusion == "success") | .name') || fail "could not read run $run's jobs"
  for job in "$SIGN_JOB" "${VERIFY_JOBS[@]}" "$(receipt_job "$id" "$version" "$sha" "$index" "$bundles")"; do
    grep -qxF -- "$job" <<<"$jobs" || fail "release $id's server image run $run has no successful '$job' job"
  done
  echo "$index"
}

case "${1:-}" in
  target)
    [[ $# -eq 3 ]] && version_ok "$2" && [[ "$3" =~ ^[0-9a-f]{40}$ ]] || fail "usage: release-image.sh target VERSION SHA"
    version=$2 sha=$3
    if ! applies "$version"; then
      note "v$version is before the server image's $IMAGE_FROM line; nothing to do."
      printf 'action=none\n'
      exit 0
    fi
    ids=$(gh api --paginate "repos/$REPO/releases" --jq ".[] | select(.name == \"v$version\") | .id")
    [[ "$(count <<<"$ids")" -eq 1 ]] || fail "$(count <<<"$ids") releases are named v$version, not one"
    json=$(release "$ids" "$sha" "$version")
    body=$(jq -r '.body // ""' <<<"$json")
    kind=final published=false
    [[ "$version" != *-* ]] || kind=prerelease
    [[ "$(jq -r .draft <<<"$json")" == true ]] || published=true
    printf 'id=%s\nkind=%s\npublished=%s\nplatforms=["amd64","arm64"]\n' "$ids" "$kind" "$published"
    case "$(image_state "$body")" in
      bad) fail "release $ids has more than one or a malformed server image record; fix it by hand" ;;
      one)
        if [[ "$published" == true && "$kind" == final ]] && grep -qF "$DROPPED" <<<"$body"; then
          note "v$version (release $ids) was published without its image (drop_image, #1869); no tag."
          printf 'action=none\n'
        elif [[ "$published" == true ]]; then
          printf 'action=tag\n'
        else
          note "v$version (release $ids) already records its image; X.Y.Z is added when it is published."
          printf 'action=none\n'
        fi
        exit 0
        ;;
    esac
    if [[ "$kind" == final && "$published" == true ]]; then
      note "v$version (release $ids) was published without an image (optional while it incubates); nothing built."
      printf 'action=none\n'
      exit 0
    fi
    if ! gh api "repos/$REPO/contents/docker/server/Dockerfile?ref=$sha" --jq .sha >/dev/null 2>&1; then
      note "v$version (release $ids): $sha has no docker/server/Dockerfile; no image for this release."
      printf 'action=none\n'
      exit 0
    fi
    for p in $PLATFORMS; do
      case "$(bundle_state "$body" "$p")" in
        one) ;;
        bad) fail "release $ids has a malformed $p server bundle record" ;;
        none)
          note "v$version (release $ids): the $p server bundle is not recorded yet; the image waits for it (reconciled every 6 hours)."
          printf 'action=none\n'
          exit 0
          ;;
      esac
    done
    printf 'action=build\n'
    ;;
  fetch)
    [[ $# -eq 5 && "$2" =~ ^[0-9]+$ && "$4" =~ ^[0-9a-f]{40}$ ]] && version_ok "$3" ||
      fail "usage: release-image.sh fetch ID VERSION SHA DIR"
    id=$2 version=$3 sha=$4 dir=$5
    json=$(release "$id" "$sha" "$version")
    body=$(jq -r '.body // ""' <<<"$json")
    mkdir -p "$dir"
    for p in $PLATFORMS; do
      [[ "$(bundle_state "$body" "$p")" == one ]] || fail "release $id has no single $p server bundle record"
      read -r -a want <<<"$(bundle_record "$body" "$p" | cut -d' ' -f2-)"
      read -r -a names <<<"$(bundle_names "$version" "$p")"
      for i in 0 1 2; do
        asset=$(jq -r --arg n "${names[$i]}" '[.assets[] | select(.name == $n) | .id] | if length == 1 then .[0] else "" end' <<<"$json")
        [[ -n "$asset" ]] || fail "release $id has no single ${names[$i]}"
        gh api -H "Accept: application/octet-stream" "repos/$REPO/releases/assets/$asset" >"$dir/${names[$i]}" ||
          fail "could not download ${names[$i]}"
        [[ "sha256:$(sha256sum <"$dir/${names[$i]}" | cut -d' ' -f1)" == "${want[$i]}" ]] ||
          fail "${names[$i]} is not the recorded file"
      done
    done
    printf 'bundles=%s\n' "$(bundle_manifests "$body")"
    ;;
  receipt)
    [[ $# -eq 6 && "$2" =~ ^[0-9]+$ && "$4" =~ ^[0-9a-f]{40}$ && "$5" =~ ^sha256:[0-9a-f]{64}$ &&
      "$6" =~ ^sha256:[0-9a-f]{64}\ sha256:[0-9a-f]{64}$ ]] && version_ok "$3" ||
      fail "usage: release-image.sh receipt ID VERSION SHA INDEX 'BUNDLE_MANIFEST BUNDLE_MANIFEST'"
    printf 'receipt=%s\n' "$(receipt_hash "$2" "$3" "$4" "$5" "$6")"
    ;;
  record)
    [[ $# -eq 6 && "$2" =~ ^[0-9]+$ && "$4" =~ ^[0-9a-f]{40}$ && "$5" =~ ^[0-9]+$ && "$6" =~ ^sha256:[0-9a-f]{64}$ ]] &&
      version_ok "$3" || fail "usage: release-image.sh record ID VERSION SHA RUN INDEX"
    id=$2 version=$3 sha=$4 run=$5 index=$6
    marker="<!-- $IMAGE_TOKEN: $run $index -->"
    json=$(release "$id" "$sha" "$version")
    body=$(jq -r '.body // ""' <<<"$json")
    if [[ "$version" != *-* && "$(jq -r .draft <<<"$json")" != true ]]; then
      fail "release $id is a published final; its image is recorded only while it is a draft"
    fi
    case "$(image_state "$body")" in
      one)
        [[ "$(image_record "$body")" == "$run $index" ]] || fail "release $id already records another server image; not replaced"
        note "Release $id already records this server image."
        exit 0
        ;;
      bad) fail "release $id has more than one or a malformed server image record; nothing written" ;;
    esac
    printf '%s\n\n%s' "$body" "$marker" | body_json | gh api -X PATCH "repos/$REPO/releases/$id" --input - >/dev/null
    body=$(release "$id" "$sha" "$version" | jq -r '.body // ""')
    [[ "$(image_state "$body")" == one && "$(image_record "$body")" == "$run $index" ]] ||
      fail "release $id does not read back with the server image record"
    note "Recorded the server image \`$index\` from run $run on v$version (release \`$id\`)."
    ;;
  check)
    [[ $# -eq 4 && "$2" =~ ^[0-9]+$ && "$4" =~ ^[0-9a-f]{40}$ ]] && version_ok "$3" ||
      fail "usage: release-image.sh check ID VERSION SHA"
    # Before the image's line nothing is read: such a release has no image to prove.
    applies "$3" || { printf 'index=\n'; exit 0; }
    json=$(release "$2" "$4" "$3")
    index=$(check_record "$2" "$3" "$4" "$json")
    printf 'index=%s\n' "$index"
    ;;
  recorded)
    # The tag job of the run that just wrote the record: the run is still going, so `check`
    # cannot prove it yet. Prints run= and index= of the one record.
    [[ $# -eq 4 && "$2" =~ ^[0-9]+$ && "$4" =~ ^[0-9a-f]{40}$ ]] && version_ok "$3" ||
      fail "usage: release-image.sh recorded ID VERSION SHA"
    body=$(release "$2" "$4" "$3" | jq -r '.body // ""')
    [[ "$(image_state "$body")" == one ]] || fail "release $2 has no single server image record"
    read -r run index <<<"$(image_record "$body")"
    printf 'run=%s\nindex=%s\n' "$run" "$index"
    ;;
  reconcile)
    active=$(gh api "repos/$REPO/actions/workflows/$WORKFLOW/runs?per_page=100" \
      --jq '.workflow_runs[] | select(.status != "completed") | .display_title') || fail "could not list $WORKFLOW's runs"
    since=$(date -u -d "-$RECENT_DAYS days" +%Y-%m-%dT%H:%M:%SZ)
    candidates=$(gh api --paginate "repos/$REPO/releases" \
      --jq '.[] | [.id, .target_commitish, .name, .draft, .prerelease, (.published_at // "")] | @tsv')
    while IFS=$'\t' read -r id sha name draft prerelease published_at; do
      [[ -n "$id" && "$sha" =~ ^[0-9a-f]{40}$ && "$name" == v* ]] || continue
      version=${name#v}
      version_ok "$version" && applies "$version" || continue
      body=$(gh api "repos/$REPO/releases/$id" --jq '.body // ""')
      why=""
      case "$draft:$prerelease:$(image_state "$body")" in
        true:false:none | false:true:none)
          ready=yes
          for p in $PLATFORMS; do [[ "$(bundle_state "$body" "$p")" == one ]] || ready=""; done
          [[ -n "$ready" ]] && why="no image yet"
          ;;
        false:*:one)
          [[ "$published_at" > "$since" ]] && ! grep -qF "$DROPPED" <<<"$body" && why="published recently; its tag"
          ;;
        *:*:bad) note "$name (release $id): malformed server image record; fix it by hand." ;;
      esac
      [[ -n "$why" ]] || continue
      if grep -qxF -- "$TITLE $name at $sha" <<<"$active"; then
        note "$name: a $TITLE run is already going."
        continue
      fi
      gh workflow run "$WORKFLOW" --repo "$REPO" --ref main -f version="$version" -f source_sha="$sha"
      note "$name (release $id): dispatched $TITLE for $sha ($why)."
    done <<<"$candidates"
    ;;
  *) fail "usage: release-image.sh target VERSION SHA | fetch ID VERSION SHA DIR | receipt ID VERSION SHA INDEX BUNDLES | record ID VERSION SHA RUN INDEX | check ID VERSION SHA | recorded ID VERSION SHA | reconcile" ;;
esac
