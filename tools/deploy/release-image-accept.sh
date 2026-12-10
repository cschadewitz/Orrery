#!/usr/bin/env bash
# Acceptance of a final's recorded server image (#1869): Release (accept image),
# release-accept-image.yml, and the gate in Release (publish final) (release-attach.sh publish).
#
#   release-image-accept.sh select [ID]
#                       print id=, sha=, version=, digest= and previous=, previous_sha=,
#                       previous_digest= (stdout holds only these) for one final draft (ID, or
#                       the oldest) whose recorded image (`orrery-image-run`, #1865) has no
#                       acceptance record and no drop decision; nothing if none. The previous
#                       fields name the upgrade baseline: the newest published final older than
#                       it with an image, which must carry a verified acceptance (empty: a fresh
#                       acceptance, when no older final has an image)
#   release-image-accept.sh accept ID SHA VERSION RUN_ID DIGEST
#                       record that RUN_ID accepted draft ID's image DIGEST; re-validates the draft
#   release-image-accept.sh drop ID
#                       record the decision to publish final draft ID without its image while the
#                       image is optional (#1865); removes nothing
#   release-image-accept.sh check ID VERSION SHA
#                       the publish gate: print image=none (no image recorded), image=dropped (the
#                       drop decision) or image=accepted digest=… (the recorded image, accepted by
#                       a successful run of this workflow whose receipt job names exactly this
#                       release, version, commit and digest); fail for anything else
#   release-image-accept.sh receipt-name ID VERSION SHA DIGEST
#                       the acceptance run's receipt job name (keep release-accept-image.yml's
#                       record job name in step)
#
# Environment: GH_TOKEN, REPO.
set -euo pipefail
fail() { echo "::error::$*" >&2; exit 1; }
# Notes go to stderr and the summary: `select`'s stdout is the step's GITHUB_OUTPUT.
note() { echo "$*" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}" >&2; }
records() { grep -oE "$1" || true; }

# Release (server image)'s record (#1865) and this workflow's.
IMAGE_RE='<!-- orrery-image-run: [0-9]+ sha256:[0-9a-f]{64} -->'
ACCEPTED_RE='<!-- orrery-image-accepted: [0-9]+ sha256:[0-9a-f]{64} -->'
DROPPED='<!-- orrery-image-dropped -->'
WORKFLOW=.github/workflows/release-accept-image.yml

receipt_name() { echo "image acceptance receipt: release $1 v$2 $3 $4"; }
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
# accepted_run BODY DIGEST: the run of the one acceptance record for DIGEST; "" without one.
# An acceptance of other bytes, or several, is a stop.
accepted_run() {
  local strict loose
  strict=$(records "$ACCEPTED_RE" <<<"$1")
  loose=$(grep -o 'orrery-image-accepted' <<<"$1" | grep -c . || true)
  [[ "$loose" -ne 0 ]] || return 0
  [[ "$loose" -eq 1 && $(grep -c . <<<"$strict") -eq 1 ]] || fail "more than one, or a malformed, image acceptance record; fix it by hand"
  [[ "$(awk '{print $4}' <<<"$strict")" == "$2" ]] || fail "the image acceptance record is for other bytes than the recorded image $2: $strict"
  awk '{print $3}' <<<"$strict"
}
# run_accepted RUN ID VERSION SHA DIGEST: RUN is a successful run of this workflow on main of
# this repository whose receipt job names exactly that release, version, commit and digest.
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
  want=$(receipt_name "$2" "$3" "$4" "$5")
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
    run=$(accepted_run "$body" "$digest")
    [[ -n "$run" ]] && run_accepted "$run" "$id" "$older" "$sha" "$digest" ||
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
      accepted=$(accepted_run "$body" "$digest")
      if [[ -n "$accepted" ]]; then
        note "$name (release $id): image acceptance already recorded."
        continue
      fi
      base=$(baseline "$version")
      read -r previous previous_sha previous_digest <<<"${base:-}"
      note "Accepting $name's image \`$digest\` (release $id); upgrade from: ${previous:+v$previous \`$previous_digest\`}${previous:-none, no earlier final has an image (fresh)}."
      printf 'id=%s\nsha=%s\nversion=%s\ndigest=%s\nprevious=%s\nprevious_sha=%s\nprevious_digest=%s\n' \
        "$id" "$sha" "$version" "$digest" "${previous:-}" "${previous_sha:-}" "${previous_digest:-}"
      exit 0
    done <<<"$drafts"
    note "No final draft is waiting for image acceptance."
    ;;
  accept)
    [[ $# -eq 6 && "$2" =~ ^[0-9]+$ && "$3" =~ ^[0-9a-f]{40}$ && "$4" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$5" =~ ^[0-9]+$ &&
      "$6" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "usage: release-image-accept.sh accept ID SHA VERSION RUN_ID DIGEST"
    id=$2 sha=$3 version=$4 run=$5 digest=$6
    marker="<!-- orrery-image-accepted: $run $digest -->"
    body=$(final_draft "$id" "$sha" "$version")
    ! grep -qF "$DROPPED" <<<"$body" || fail "release $id publishes without its image (drop decision); nothing written"
    recorded=$(image_digest "$body")
    [[ "$recorded" == "$digest" ]] || fail "release $id's recorded image is not $digest; nothing written"
    accepted=$(accepted_run "$body" "$digest")
    if [[ -n "$accepted" ]]; then
      note "v$version (release \`$id\`): acceptance of image \`$digest\` was already recorded."
      exit 0
    fi
    jq -n --arg body "$body"$'\n\n'"$marker" '{body: $body}' |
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
    jq -n --arg body "$body"$'\n\n'"$DROPPED" '{body: $body}' |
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
    run=$(accepted_run "$body" "$digest")
    [[ -n "$run" ]] ||
      fail "release $id's image $digest has no acceptance record; wait for Release (accept image), or dispatch it with drop_image to publish without the image"
    run_accepted "$run" "$id" "$version" "$sha" "$digest" ||
      fail "release $id's image $digest has no verified acceptance (run $run); dispatch Release (accept image) again, or with drop_image"
    printf 'image=accepted\ndigest=%s\n' "$digest"
    ;;
  receipt-name)
    [[ $# -eq 5 ]] || fail "usage: release-image-accept.sh receipt-name ID VERSION SHA DIGEST"
    receipt_name "$2" "$3" "$4" "$5"
    ;;
  *) fail "usage: release-image-accept.sh select [ID] | accept ID SHA VERSION RUN_ID DIGEST | drop ID | check ID VERSION SHA | receipt-name ID VERSION SHA DIGEST" ;;
esac
