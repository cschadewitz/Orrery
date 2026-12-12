#!/usr/bin/env bash
# Acceptance of a final's recorded server image (#1869): Release (accept image),
# release-accept-image.yml, and the gate in Release (publish final) (release-attach.sh publish).
#
#   release-image-accept.sh select [ID]
#                       print id=, sha=, version=, digest=, previous=, previous_sha=,
#                       previous_digest=, baseline= and receipt= (stdout holds only these) for
#                       one final draft (ID, or the oldest) whose recorded image
#                       (`orrery-image-run`, #1865) has no drop decision and no acceptance from
#                       its current upgrade baseline; nothing if none. The previous fields name
#                       that baseline: the newest published final older than it with an image,
#                       which must carry a verified acceptance (empty: a fresh acceptance, when
#                       no older final has an image). baseline= is it as one word list
#                       (`vX.Y.Z SHA sha256:D`, or `fresh`), receipt= the receipt job name's hash
#   release-image-accept.sh accept ID SHA VERSION RUN_ID DIGEST BASELINE
#                       record that RUN_ID accepted draft ID's image DIGEST as an upgrade from
#                       BASELINE (as select printed it); re-validates the draft and refuses
#                       unless BASELINE is still the current baseline. An acceptance from an
#                       older baseline is replaced (the stale one stays in its run's history)
#   release-image-accept.sh drop ID
#                       record the decision to publish final draft ID without its image while the
#                       image is optional (#1865); removes nothing
#   release-image-accept.sh check ID VERSION SHA
#                       the publish gate: print image=none (no image recorded), image=dropped (the
#                       drop decision) or image=accepted digest=… (the recorded image, accepted by
#                       a successful run of this workflow whose receipt job names exactly this
#                       release, version, commit, digest and the current upgrade baseline);
#                       fail for anything else. An acceptance from another baseline than the
#                       current one (a prior final became eligible after it ran) is stale: it
#                       fails, and select picks the draft again, so the next scheduled run (or a
#                       dispatch with its release_id) accepts it from the current baseline
#   release-image-accept.sh receipt-name ID VERSION SHA DIGEST BASELINE
#                       the acceptance run's receipt job name (keep release-accept-image.yml's
#                       record job name in step)
#
# Environment: GH_TOKEN, REPO.
set -euo pipefail
fail() { echo "::error::$*" >&2; exit 1; }
# Notes go to stderr and the summary: `select`'s stdout is the step's GITHUB_OUTPUT.
note() { echo "$*" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}" >&2; }
# A release body read from stdin as a PATCH payload. Never `jq --arg`: a final's notes run to
# ~90,000 characters, past Windows' 32,767-character command line ("Argument list too long").
body_json() { jq -Rs '{body: .}'; }
records() { grep -oE "$1" || true; }

# Release (server image)'s record (#1865) and this workflow's.
IMAGE_RE='<!-- orrery-image-run: [0-9]+ sha256:[0-9a-f]{64} -->'
# The baseline an acceptance ran its upgrade from: `vX.Y.Z SHA sha256:D`, or `fresh`.
BASELINE_RE='(fresh|v[0-9]+\.[0-9]+\.[0-9]+ [0-9a-f]{40} sha256:[0-9a-f]{64})'
ACCEPTED_RE="<!-- orrery-image-accepted: [0-9]+ sha256:[0-9a-f]{64} from $BASELINE_RE -->"
DROPPED='<!-- orrery-image-dropped -->'
WORKFLOW=.github/workflows/release-accept-image.yml

# The receipt binds the release, version, commit, image and the baseline it was accepted from;
# its job name carries their hash (a name of them all would be too long for a job name).
receipt_hash() { # ID VERSION SHA DIGEST BASELINE
  printf 'orrery-image-acceptance/1 release=%s version=%s sha=%s index=%s baseline=%s' "$@" |
    sha256sum | awk '{print "sha256:" $1}'
}
receipt_name() { echo "image acceptance receipt: release $1 v$2 $3 $(receipt_hash "$@")"; }
# baseline_word PREVIOUS PREVIOUS_SHA PREVIOUS_DIGEST: the baseline as records name it.
baseline_word() { if [[ -n "$1" ]]; then echo "v$1 $2 $3"; else echo fresh; fi; }
# image_digest BODY: the one image record's digest; "" without one; fails on several or a
# malformed one (never written over).
image_digest() {
  local strict loose
  strict=$(records "$IMAGE_RE" <<<"$1")
  loose=$(grep -o 'orrery-image-run' <<<"$1" | grep -c . || true)
  [[ "$loose" -ne 0 ]] || return 0
  [[ "$loose" -eq 1 && $(grep -c . <<<"$strict") -eq 1 ]] || fail "more than one, or a malformed, image record; fix it by hand"
  awk '{print $4}' <<<"$strict"
}
# accepted BODY DIGEST: "RUN BASELINE" of the one acceptance record for DIGEST; "" without one.
# An acceptance of other bytes, or several, is a stop.
accepted() {
  local strict loose
  strict=$(records "$ACCEPTED_RE" <<<"$1")
  loose=$(grep -o 'orrery-image-accepted' <<<"$1" | grep -c . || true)
  [[ "$loose" -ne 0 ]] || return 0
  [[ "$loose" -eq 1 && $(grep -c . <<<"$strict") -eq 1 ]] || fail "more than one, or a malformed, image acceptance record; fix it by hand"
  [[ "$(awk '{print $4}' <<<"$strict")" == "$2" ]] || fail "the image acceptance record is for other bytes than the recorded image $2: $strict"
  sed -E 's/^<!-- orrery-image-accepted: ([0-9]+) sha256:[0-9a-f]{64} from (.*) -->$/\1 \2/' <<<"$strict"
}
# run_accepted RUN ID VERSION SHA DIGEST BASELINE: RUN is a successful run of this workflow on
# main of this repository whose receipt job names exactly that release, version, commit, digest
# and baseline.
run_accepted() {
  local run=$1 facts names want
  facts=$(gh api "repos/$REPO/actions/runs/$run" --jq \
    '[.path, .repository.full_name, .head_repository.full_name, .head_branch, .status, .conclusion] | join(" ")') ||
    { note "Image acceptance run $run cannot be read."; return 1; }
  [[ "$facts" == "$WORKFLOW $REPO $REPO main completed success" ]] ||
    { note "Run $run is not a successful Release (accept image) run on main ($facts)."; return 1; }
  [[ "$(gh api "repos/$REPO/actions/runs/$run" --jq .event)" =~ ^(workflow_dispatch|schedule)$ ]] ||
    { note "Run $run was not dispatched or scheduled."; return 1; }
  names=$(gh api --paginate "repos/$REPO/actions/runs/$run/jobs?per_page=100" \
    --jq '.jobs[] | select(.status == "completed" and .conclusion == "success") | .name') ||
    { note "Run $run's jobs cannot be read."; return 1; }
  want=$(receipt_name "$2" "$3" "$4" "$5" "$6")
  grep -qxF "$want" <<<"$names" || { note "Run $run has no successful receipt \"$want\"."; return 1; }
}
# final_draft ID SHA VERSION: refuse unless release ID is still the final draft vVERSION at SHA.
# Prints its body.
final_draft() {
  local json
  json=$(gh api "repos/$REPO/releases/$1") || fail "release $1 is gone"
  [[ "$(jq -r '[.draft, .prerelease, .target_commitish, .name] | map(tostring) | join(" ")' <<<"$json")" == "true false $2 v$3" ]] ||
    fail "release $1 is no longer the final draft v$3 at $2; nothing written"
  jq -r '.body // ""' <<<"$json"
}
# baseline VERSION: "VERSION SHA DIGEST" of the newest published final older than VERSION that
# has an image (and no drop decision), after checking its acceptance; nothing if none has one.
baseline() {
  local version=$1 finals tag id older body digest run sha
  finals=$(gh api --paginate "repos/$REPO/releases" \
    --jq '.[] | select((.draft | not) and (.prerelease | not)) | "\(.tag_name)\t\(.id)"') ||
    fail "could not read the releases; nothing selected"
  finals=$(grep -E $'^v[0-9]+\\.[0-9]+\\.[0-9]+\t[0-9]+$' <<<"$finals" | sort -t $'\t' -k1,1V -r || true)
  while IFS=$'\t' read -r tag id; do
    [[ -n "$tag" ]] || continue
    older=${tag#v}
    [[ "$older" != "$version" && "$(printf '%s\n%s\n' "$older" "$version" | sort -V | head -n1)" == "$older" ]] || continue
    body=$(gh api "repos/$REPO/releases/$id" --jq '.body // ""') || fail "could not read release $id"
    ! grep -qF "$DROPPED" <<<"$body" || continue
    digest=$(image_digest "$body")
    [[ -n "$digest" ]] || continue
    sha=$(gh api "repos/$REPO/commits/$tag" --jq .sha) || fail "could not resolve $tag"
    found=$(accepted "$body" "$digest")
    [[ -n "$found" ]] && run_accepted "${found%% *}" "$id" "$older" "$sha" "$digest" "${found#* }" ||
      fail "$tag's image $digest has no verified acceptance; it cannot be the upgrade baseline"
    echo "$older $sha $digest"
    return 0
  done <<<"$finals"
}

case "${1:-}" in
  select)
    [[ $# -le 2 && "${2:-0}" =~ ^[0-9]+$ ]] || fail "usage: release-image-accept.sh select [ID]"
    want_id=${2:-}
    drafts=$(gh api --paginate "repos/$REPO/releases" \
      --jq '.[] | select(.draft and (.prerelease | not)) | [.id, .target_commitish, .name] | @tsv' | sort -n)
    while IFS=$'\t' read -r id sha name; do
      [[ -n "$id" ]] || continue
      [[ -z "$want_id" || "$id" == "$want_id" ]] || continue
      [[ "$name" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ && "$sha" =~ ^[0-9a-f]{40}$ ]] || continue
      version=${name#v}
      body=$(gh api "repos/$REPO/releases/$id" --jq '.body // ""')
      if grep -qF "$DROPPED" <<<"$body"; then
        note "$name (release $id): publishes without its image (drop decision); nothing to accept."
        continue
      fi
      digest=$(image_digest "$body")
      [[ -n "$digest" ]] || { note "$name (release $id): no image recorded yet; nothing to accept."; continue; }
      found=$(accepted "$body" "$digest")
      base=$(baseline "$version")
      previous="" previous_sha="" previous_digest=""
      read -r previous previous_sha previous_digest <<<"${base:-}"
      word=$(baseline_word "$previous" "$previous_sha" "$previous_digest")
      if [[ -n "$found" && "${found#* }" == "$word" ]]; then
        note "$name (release $id): image acceptance from the current baseline ($word) already recorded."
        continue
      fi
      [[ -z "$found" ]] ||
        note "$name (release $id): its image acceptance (run ${found%% *}) is from ${found#* }, but the upgrade baseline is now $word; accepting it again."
      note "Accepting $name's image \`$digest\` (release $id); upgrade from: ${previous:+v$previous \`$previous_digest\`}${previous:-none, no earlier final has an image (fresh)}."
      printf 'id=%s\nsha=%s\nversion=%s\ndigest=%s\nprevious=%s\nprevious_sha=%s\nprevious_digest=%s\nbaseline=%s\nreceipt=%s\n' \
        "$id" "$sha" "$version" "$digest" "$previous" "$previous_sha" "$previous_digest" "$word" \
        "$(receipt_hash "$id" "$version" "$sha" "$digest" "$word")"
      exit 0
    done <<<"$drafts"
    note "No final draft is waiting for image acceptance."
    ;;
  accept)
    [[ $# -eq 7 && "$2" =~ ^[0-9]+$ && "$3" =~ ^[0-9a-f]{40}$ && "$4" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$5" =~ ^[0-9]+$ &&
      "$6" =~ ^sha256:[0-9a-f]{64}$ && "$7" =~ ^$BASELINE_RE$ ]] ||
      fail "usage: release-image-accept.sh accept ID SHA VERSION RUN_ID DIGEST BASELINE"
    id=$2 sha=$3 version=$4 run=$5 digest=$6 word=$7
    marker="<!-- orrery-image-accepted: $run $digest from $word -->"
    body=$(final_draft "$id" "$sha" "$version")
    ! grep -qF "$DROPPED" <<<"$body" || fail "release $id publishes without its image (drop decision); nothing written"
    recorded=$(image_digest "$body")
    [[ "$recorded" == "$digest" ]] || fail "release $id's recorded image is not $digest; nothing written"
    # The baseline this run exercised must still be the one the gate will require.
    base=$(baseline "$version")
    previous="" previous_sha="" previous_digest=""
    read -r previous previous_sha previous_digest <<<"${base:-}"
    current=$(baseline_word "$previous" "$previous_sha" "$previous_digest")
    [[ "$current" == "$word" ]] ||
      fail "this run upgraded from $word, but v$version's baseline is now $current; nothing written (the next Release (accept image) run accepts it from $current)"
    found=$(accepted "$body" "$digest")
    if [[ -n "$found" && "${found#* }" == "$word" ]]; then
      note "v$version (release \`$id\`): acceptance of image \`$digest\` from $word was already recorded."
      exit 0
    fi
    # A stale acceptance (from an older baseline) is replaced, never kept beside the new one.
    if [[ -n "$found" ]]; then
      body=$(grep -vE "^$ACCEPTED_RE\$" <<<"$body" || true)
      note "v$version (release \`$id\`): replacing the acceptance from ${found#* } (run ${found%% *})."
    fi
    printf '%s\n\n%s' "$body" "$marker" | body_json |
      gh api -X PATCH "repos/$REPO/releases/$id" --input - >/dev/null
    [[ "$(gh api "repos/$REPO/releases/$id" --jq "[.draft, ((.body // \"\") | contains(\"$marker\"))] | map(tostring) | join(\" \")")" == "true true" ]] ||
      fail "draft $id does not read back with its image acceptance record"
    note "Recorded acceptance of image \`$digest\` (run $run) on draft v$version (release \`$id\`)."
    ;;
  drop)
    [[ $# -eq 2 && "$2" =~ ^[0-9]+$ ]] || fail "usage: release-image-accept.sh drop ID (the final draft's release id)"
    id=$2
    json=$(gh api "repos/$REPO/releases/$id") || fail "release $id not found"
    read -r draft prerelease sha name <<<"$(jq -r '[.draft, .prerelease, .target_commitish, .name] | map(tostring) | join(" ")' <<<"$json")"
    [[ "$draft $prerelease" == "true false" && "$name" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
      fail "release $id is not a final draft ($name); nothing written"
    body=$(final_draft "$id" "$sha" "${name#v}")
    if grep -qF "$DROPPED" <<<"$body"; then
      note "Draft $name (release \`$id\`) already publishes without its image."
      exit 0
    fi
    printf '%s\n\n%s' "$body" "$DROPPED" | body_json |
      gh api -X PATCH "repos/$REPO/releases/$id" --input - >/dev/null
    [[ "$(gh api "repos/$REPO/releases/$id" --jq "[.draft, ((.body // \"\") | contains(\"$DROPPED\"))] | map(tostring) | join(\" \")")" == "true true" ]] ||
      fail "draft $id does not read back with the drop decision"
    note "Draft $name (release \`$id\`) publishes without its image: the decision is recorded; nothing was removed."
    ;;
  check)
    [[ $# -eq 4 && "$2" =~ ^[0-9]+$ && "$3" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$4" =~ ^[0-9a-f]{40}$ ]] ||
      fail "usage: release-image-accept.sh check ID VERSION SHA"
    id=$2 version=$3 sha=$4
    body=$(gh api "repos/$REPO/releases/$id" --jq '.body // ""') || fail "release $id not found"
    if grep -qF "$DROPPED" <<<"$body"; then
      note "v$version (release \`$id\`) publishes without its image (drop decision)."
      echo image=dropped
      exit 0
    fi
    digest=$(image_digest "$body")
    if [[ -z "$digest" ]]; then
      echo image=none
      exit 0
    fi
    found=$(accepted "$body" "$digest")
    [[ -n "$found" ]] ||
      fail "release $id's image $digest has no acceptance record; wait for Release (accept image), or dispatch it with drop_image to publish without the image"
    run=${found%% *} word=${found#* }
    # The upgrade the guide documents is from the newest earlier final's image: the acceptance
    # must have exercised that one, as it is now.
    base=$(baseline "$version")
    previous="" previous_sha="" previous_digest=""
    read -r previous previous_sha previous_digest <<<"${base:-}"
    current=$(baseline_word "$previous" "$previous_sha" "$previous_digest")
    [[ "$word" == "$current" ]] ||
      fail "release $id's image acceptance (run $run) upgraded from $word, but its upgrade baseline is now $current; Release (accept image) accepts it again on its next scheduled run (or dispatch it with release_id $id), then publish"
    run_accepted "$run" "$id" "$version" "$sha" "$digest" "$word" ||
      fail "release $id's image $digest has no verified acceptance (run $run); dispatch Release (accept image) again, or with drop_image"
    note "v$version (release \`$id\`): image \`$digest\` accepted by run $run, upgrading from $word (the current baseline)."
    printf 'image=accepted\ndigest=%s\n' "$digest"
    ;;
  receipt-name)
    [[ $# -eq 6 ]] || fail "usage: release-image-accept.sh receipt-name ID VERSION SHA DIGEST BASELINE"
    receipt_name "$2" "$3" "$4" "$5" "$6"
    ;;
  *) fail "usage: release-image-accept.sh select [ID] | accept ID SHA VERSION RUN_ID DIGEST BASELINE | drop ID | check ID VERSION SHA | receipt-name ID VERSION SHA DIGEST BASELINE" ;;
esac
