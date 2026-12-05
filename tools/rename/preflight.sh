#!/usr/bin/env bash
# Checks before the Orrery cutover. Changes nothing (--dry-run is accepted and means the same).
# See tools/rename/README.md.
#
#   CLOUDFLARE_API_TOKEN=... CLOUDFLARE_ACCOUNT_ID=... tools/rename/preflight.sh [--rings FILE]
#
# 1. Rename-Migration of both repositories is up to date with main (main has nothing it lacks).
# 2. The bridge release (BRIDGE_VERSION, default 0.8.1) or later as the full stable baseline, and on
#    every other feed ring that offers a version (never only a partial rollout),
#    desktop and server: every install can follow the rename. The ring state is rings.json, as
#    tools/deploy/feed-r2.sh read-rings writes it: give a copy with --rings FILE, or set the feed
#    reader's AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY / FEED_ACCOUNT_ID / FEED_BUCKET and this
#    reads it the same way.
# 3. Both zones (orrery-control.dev, orrery-control.com) are Active in Cloudflare.
# 4. The Cloudflare token is active and can read what cloudflare.sh changes: Pages, DNS of both
#    zones, the redirect ruleset, Workers domains. gh can administer both repositories.
# 5. Every CUTOVER_AZURE_TARGETS credential resolves (cutover-lib.sh azure_plan), and no other
#    credential of your Entra applications names an old repository.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=cutover-lib.sh
. "$here/cutover-lib.sh"

BRIDGE_VERSION="${BRIDGE_VERSION:-0.8.1}"
RINGS_FILE=""
parse_common "$@"
set -- "${REST[@]+"${REST[@]}"}"
while (($#)); do
  case "$1" in
    --rings)
      RINGS_FILE="${2:?--rings needs a file}"
      shift 2
      ;;
    *) die "usage: preflight.sh [--rings FILE]" ;;
  esac
done

step "GitHub: Rename-Migration up to date with main"
for repo in "$OLD_REPO" "$OLD_INFRA"; do
  if ! info=$(ghq "repos/$OWNER/$repo"); then
    bad "$OWNER/$repo not readable"
    continue
  fi
  [[ "$(jq -r '.permissions.admin // false' <<<"$info")" == "true" ]] && ok "$repo: gh can administer it" ||
    bad "$repo: gh cannot administer it (rename needs admin)"
  if ! compare=$(ghq "repos/$OWNER/$repo/compare/Rename-Migration...main"); then
    bad "$repo: no Rename-Migration branch to compare"
    continue
  fi
  ahead=$(jq -r .ahead_by <<<"$compare")
  if [[ "$ahead" == "0" ]]; then ok "$repo: Rename-Migration has all of main"; else bad "$repo: main is $ahead commit(s) ahead of Rename-Migration; merge main first"; fi
done
for name in "$NEW_REPO" "$NEW_INFRA"; do
  if occupant=$(ghq "repos/$OWNER/$name"); then
    [[ "$(jq -r .private <<<"$occupant")" == "true" ]] && ok "$name is the private placeholder github.sh moves aside" ||
      bad "$OWNER/$name is public: github.sh would refuse to move it"
  else
    ok "$name is free"
  fi
done

step "Feed: the bridge ($BRIDGE_VERSION or later) as the stable baseline and on every ring that offers a version"
rings=""
if [[ -n "$RINGS_FILE" ]]; then
  rings=$(node "$here/../deploy/feed-rings.js" "$RINGS_FILE" show) || bad "cannot read $RINGS_FILE"
elif [[ -n "${FEED_BUCKET:-}" && -n "${AWS_ACCESS_KEY_ID:-}" ]]; then
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  if bash "$here/../deploy/feed-r2.sh" read-rings "$work/rings.json" >/dev/null; then
    rings=$(cat "$work/rings.json")
  else
    bad "feed-r2.sh read-rings failed"
  fi
else
  bad "no ring state: pass --rings FILE (from the feed watchdog's summary, or feed-r2.sh read-rings)"
  say "        or set the feed reader's AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY, FEED_ACCOUNT_ID, FEED_BUCKET"
fi
if [[ -n "$rings" ]]; then
  # Stable is the supported path for desktops and servers: it must offer a full baseline (not
  # only a partial rollout) of the bridge or later. Any other ring that offers something must do
  # the same; a ring offering nothing has no install to follow it. The validator ends with a
  # `done` line, so a validator that fails or stops early is never read as a pass.
  for channel in desktop server; do
    if ! verdicts=$(node --input-type=module -e '
      const { pathToFileURL } = await import("node:url");
      const { compareVersions } = await import(pathToFileURL(process.argv[1]).href);
      const rings = JSON.parse(process.argv[2]);
      const [channel, bridge] = [process.argv[3], process.argv[4]];
      const table = (channel === "desktop" ? rings.rings : rings.server) ?? {};
      // A stopped server channel answers 503 to every server, whatever its rings offer.
      if (channel === "server" && rings.serverStop === true) console.log("low server channel is stopped (serverStop): servers get no update at all");
      for (const name of ["internal", "preview", "stable"]) {
        const ring = table[name] ?? {};
        const full = ring.version;
        const partial = ring.rollout?.version;
        if (!full && !partial) {
          console.log(name === "stable" ? `low stable ${channel}: nothing offered; stable must offer ${bridge} or later` : `none ${name} ${channel}: nothing offered`);
          continue;
        }
        if (!full) {
          console.log(`low ${name} ${channel}: only a partial rollout (${partial}); installs outside it get no ${bridge} baseline`);
          continue;
        }
        const offered = [full, partial].filter(Boolean);
        const low = offered.reduce((a, b) => (compareVersions(a, b) < 0 ? a : b));
        console.log(
          compareVersions(low, bridge) >= 0
            ? `ok ${name} ${channel} offers ${offered.join(" + ")}`
            : `low ${name} ${channel} offers ${low}, not ${bridge} or later`,
        );
      }
      console.log("done");
    ' "$here/../deploy/feed-worker/rings.js" "$rings" "$channel" "$BRIDGE_VERSION" 2>&1) || [[ "$(tail -n 1 <<<"$verdicts")" != "done" ]]; then
      bad "the $channel ring check did not complete: $(tail -n 1 <<<"$verdicts")"
      continue
    fi
    while IFS= read -r line; do
      case "$line" in
        done) ;;
        ok\ *) ok "${line#ok }" ;;
        none\ *) say "  -     ${line#none }" ;;
        *) bad "${line#low }" ;;
      esac
    done <<<"$verdicts"
  done
fi

step "Cloudflare: token and zones"
if [[ -z "${CLOUDFLARE_API_TOKEN:-}" ]]; then
  bad "CLOUDFLARE_API_TOKEN is not set"
else
  if status=$(cf GET /user/tokens/verify | jq -r .result.status) && [[ "$status" == "active" ]]; then ok "token active"; else bad "token not active"; fi
  for zone in "$DOCS_ZONE" "$SITE_ZONE"; do
    found=$(cf GET "/zones?name=$zone" | jq -c '.result[0] // empty') || found=""
    if [[ -z "$found" ]]; then
      bad "$zone: not visible to this token"
      continue
    fi
    [[ "$(jq -r .status <<<"$found")" == "active" ]] && ok "$zone: Active" || bad "$zone: $(jq -r .status <<<"$found"), not Active"
    id=$(jq -r .id <<<"$found")
    cf GET "/zones/$id/dns_records?per_page=1" >/dev/null && ok "$zone: DNS readable" || bad "$zone: token cannot read DNS"
  done
  if site=$(zone_id "$SITE_ZONE") && [[ -n "$site" ]]; then
    # A zone without the phase yet answers 404: that is readable enough.
    if out=$(cf GET "/zones/$site/rulesets/phases/http_request_dynamic_redirect/entrypoint" 2>/dev/null) ||
      [[ "$(jq -r '.errors[0].code // empty' <<<"$out" 2>/dev/null)" == "10003" ]]; then
      ok "$SITE_ZONE: redirect rules readable"
    else
      bad "$SITE_ZONE: token cannot read the redirect rules (Zone > Single Redirect / Dynamic URL Redirects)"
    fi
  fi
  if [[ -n "${CLOUDFLARE_ACCOUNT_ID:-}" ]]; then
    cf GET "/accounts/$CLOUDFLARE_ACCOUNT_ID/pages/projects" >/dev/null && ok "Pages readable" || bad "token cannot read Pages (Account > Cloudflare Pages: Edit)"
    cf GET "/accounts/$CLOUDFLARE_ACCOUNT_ID/workers/domains" >/dev/null && ok "Workers domains readable" ||
      bad "token cannot read Workers domains (Account > Workers Scripts: Edit)"
  else
    bad "CLOUDFLARE_ACCOUNT_ID is not set"
  fi
fi

step "Azure: the federated credentials the rename re-points"
azure_plan
for problem in "${AZURE_PROBLEMS[@]+"${AZURE_PROBLEMS[@]}"}"; do bad "$problem"; done
for line in "${AZURE_DONE[@]+"${AZURE_DONE[@]}"}"; do ok "already $line"; done
for line in "${AZURE_PLAN[@]+"${AZURE_PLAN[@]}"}"; do
  IFS=$'\t' read -r app id before after _ <<<"$line"
  ok "$app credential $id: $before, github.sh --repos --apply-azure points it at $after"
done
# Any other credential of your applications (or of a target's) whose subject names an old
# repository would stop signing in to Azure after the rename: it must be a target too.
if ((${#AZURE_PROBLEMS[@]} == 0)); then
  if ! mine=$(az ad app list --show-mine --query '[].appId' -o json 2>/dev/null) ||
    ! jq -e 'type == "array"' >/dev/null 2>&1 <<<"$mine"; then
    bad "cannot list your Entra applications (az ad app list --show-mine)"
  else
    expected=$(printf '%s\n' "${AZURE_SUBJECTS[@]}" | jq -R . | jq -sc .)
    apps=$( (jq -r '.[]' <<<"$mine"; IFS=','; for entry in $AZURE_TARGETS; do entry="${entry//[[:space:]]/}"; [[ -n "$entry" ]] && printf '%s\n' "${entry%%=*}"; done) | tr '[:upper:]' '[:lower:]' | sort -u)
    while IFS= read -r app; do
      [[ -z "$app" ]] && continue
      if ! credentials=$(az ad app federated-credential list --id "$app" -o json 2>/dev/null) ||
        ! jq -e 'type == "array"' >/dev/null 2>&1 <<<"$credentials"; then
        bad "cannot list the federated credentials of $app"
        continue
      fi
      while IFS= read -r stray; do
        [[ -n "$stray" ]] && bad "$app: credential subject $stray names an old repository but is not in CUTOVER_AZURE_TARGETS"
      done < <(jq -r --argjson expected "$expected" --arg re "^repo:$OWNER(@[0-9]+)?/($OLD_REPO|$OLD_INFRA)(@[0-9]+)?:" \
        --arg app "$app" '.[] | .subject | select(test($re; "i")) | select(($app + " " + .) as $s | $expected | index($s) | not)' <<<"$credentials")
    done <<<"$apps"
  fi
fi

if ((FAILED)); then say $'\npreflight: NOT ready'; else say $'\npreflight: ready'; fi
exit "$FAILED"
