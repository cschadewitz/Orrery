#!/usr/bin/env bash
# The work of .github/workflows/feature-sync.yml: for each origin `feature/*` branch, merge main
# into `feature-sync/<name>` and keep one pull request open for it; merge that pull request once
# its head is exactly that merge and the required CI job passed on it (and AUTO_MERGE is true); report a conflict on one `sync-conflict`
# issue per branch. Run from main's checkout with every branch fetched.
# Environment: GH_TOKEN, REPO, AUTO_MERGE, GITHUB_STEP_SUMMARY.
set -euo pipefail
git config user.name "github-actions[bot]"
git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
summary() { echo "$*" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"; }
# Issues and labels go through ISSUES_TOKEN (the workflow's own GITHUB_TOKEN, which has
# `issues: write`): the release App that pushes and merges is not granted Issues.
gh_issues() { GH_TOKEN="${ISSUES_TOKEN:-$GH_TOKEN}" gh "$@"; }
gh_issues label create sync-conflict --repo "$REPO" --force --color d93f0b \
  --description "main does not merge cleanly into a feature branch" >/dev/null 2>&1 || true

git fetch -q --prune origin '+refs/heads/*:refs/remotes/origin/*'
main=$(git rev-parse refs/remotes/origin/main)
mapfile -t branches < <(git for-each-ref --format='%(refname:lstrip=4)' 'refs/remotes/origin/feature/')

# The CI job a sync must pass, from ci.yml, on a `pull_request` run for the sync pull request.
REQUIRED_WORKFLOW=.github/workflows/ci.yml
REQUIRED_CHECK="check (node 24)"

# all_pages PATH FIELD: every item of a paged GitHub list, as one JSON array. Fails when a page
# cannot be read, or when the distinct items are not as many as GitHub's own count.
all_pages() {
  local pages
  pages=$(gh api --paginate "$1" --jq "{total_count, items: .$2}") || return 1
  jq -ces '(map(.items[]) | unique_by(.id)) as $all
    | if length > 0 and all(.[]; .total_count == ($all | length)) then $all else error("incomplete") end' <<<"$pages" 2>/dev/null
}

# ci_verdict PR SHA: "green", "pending: why" or "failing: why". Green needs positive evidence:
# the latest ci.yml pull_request run for this pull request at exactly SHA completed, and its own
# `check (node 24)` job (same check suite, GitHub Actions) succeeded; a missing, queued, skipped
# or neutral required job is not green, and no other check on SHA may have failed. CI checks out
# the pull request's merge ref; because the head already contains the feature branch, that ref's
# tree is the head's.
# Both lists are read page by page (a head can have over 100 check runs), and a list that cannot be
# read whole is never green.
ci_verdict() {
  local run checks
  if ! run=$(all_pages "repos/$REPO/actions/runs?head_sha=$2&event=pull_request&per_page=100" workflow_runs); then
    echo "pending: the CI runs could not be read in full"; return
  fi
  if ! checks=$(all_pages "repos/$REPO/commits/$2/check-runs?per_page=100" check_runs); then
    echo "pending: the check runs could not be read in full"; return
  fi
  run=$(jq -c --argjson pr "$1" --arg sha "$2" --arg path "$REQUIRED_WORKFLOW" '
    [.[] | select(.path == $path and .head_sha == $sha and ([.pull_requests[]?.number] | index($pr)))]
    | sort_by(.run_number) | last | if . == null then null else {status, conclusion, check_suite_id} end' <<<"$run")
  # The check runs go in on stdin: as an argument they can pass the kernel's per-argument limit
  # (128 KiB) once check outputs are long ("Argument list too long", 2026-12-15).
  printf '%s' "$checks" | jq -r --argjson run "$run" --arg sha "$2" --arg name "$REQUIRED_CHECK" '
    (map(select(.head_sha == null or .head_sha == $sha))) as $c
    | if $run == null then "pending: no CI run for this head yet"
      elif $run.status != "completed" then "pending: CI is \($run.status)"
      else
        ([$c[] | select(.name == $name and .app.slug == "github-actions" and .check_suite.id == $run.check_suite_id)] | last) as $req
        | if $req == null then "failing: CI finished without a \($name) result"
          elif $req.conclusion != "success" then "failing: \($name) concluded \($req.conclusion // "nothing")"
          elif any($c[]; .status != "completed") then "pending: other checks are running"
          elif any($c[]; (.conclusion // "") as $x | $x != "success" and $x != "neutral" and $x != "skipped") then "failing: another check failed"
          else "green" end
      end'
}

# candidate_problem SHA FEATURE_HEAD MAIN CROSS IS_BOT: prints why SHA is not exactly the bot's
# clean merge of FEATURE_HEAD and MAIN in this repository, and fails; succeeds silently if it is.
candidate_problem() {
  local parents expected
  if [ "$4" != "false" ]; then echo "it comes from another repository"; return 1; fi
  if [ "$5" != "true" ]; then echo "it was not opened by a bot"; return 1; fi
  parents=$(git rev-list --parents -n 1 "$1" | cut -d' ' -f2-)
  if [ "$parents" != "$2 $3" ]; then echo "its head's parents are not the feature head and main"; return 1; fi
  if ! expected=$(git merge-tree --write-tree "$2" "$3" 2>/dev/null); then
    echo "main does not merge cleanly into the feature head"; return 1
  fi
  if [ "$(git rev-parse "$1^{tree}")" != "$expected" ]; then
    echo "its contents differ from the clean merge"; return 1
  fi
}

# The open sync pull request's fields, space separated, with explicit booleans kept (jq's `//`
# would turn `false` into the fallback): number, head, cross-repository, author is a bot, labels.
PR_FIELDS='if length == 0 then "" else .[0] | [(.number | tostring), .headRefOid, (.isCrossRepository | tostring), (.author.is_bot | tostring), ([.labels[]?.name] | join(",") | if . == "" then "-" else . end)] | join(" ") end'

# GitHub Actions' app id: the required check must come from it, not from any app that can post
# a check run of the same name.
ACTIONS_APP_ID=15368

# ruleset_problem BRANCH: prints why BRANCH is not protected the way unattended merging relies
# on, and fails; succeeds silently when it is. It needs one active ruleset on BRANCH that
# requires a pull request and `check (node 24)` from GitHub Actions under the strict (up to
# date with the base) policy, with no bypass actors at all, so no credential, the merging one
# included, can merge past it. When GitHub hides the bypass list from the token (it omits the
# field), current_user_can_bypass must be exactly "never": then the merging credential cannot
# bypass, though other actors are not verified. A present but malformed field never qualifies.
# The message names why each candidate ruleset did not qualify.
ruleset_problem() {
  local rules id ruleset
  if ! rules=$(gh api "repos/$REPO/rules/branches/$1" 2>/dev/null); then
    echo "its rules could not be read"; return 1
  fi
  local seen=() why
  for id in $(jq -r --arg c "$REQUIRED_CHECK" --argjson app "$ACTIONS_APP_ID" '
      .[] | select(.type == "required_status_checks"
        and .parameters.strict_required_status_checks_policy == true
        and any(.parameters.required_status_checks[]; .context == $c and .integration_id == $app))
      | .ruleset_id // empty' <<<"$rules" | sort -u); do
    if ! ruleset=$(gh api "repos/$REPO/rulesets/$id" 2>/dev/null); then
      seen+=("ruleset $id could not be read"); continue
    fi
    # "qualifies: <basis>", or why this candidate does not. Only a successful parse that prints
    # one such line counts; a jq failure or any other output leaves the ruleset unverified.
    if ! why=$(jq -r --arg id "$id" '
      if type != "object" then "ruleset \($id) is not a JSON object"
      elif .enforcement != "active" then "ruleset \($id) is not active"
      elif (.rules | type) != "array" then "ruleset \($id) has malformed rules"
      elif any(.rules[]; .type == "pull_request") | not then "ruleset \($id) does not require a pull request"
      # Visible bypass list: it must be empty.
      elif has("bypass_actors") then
        if (.bypass_actors | type) != "array" then "ruleset \($id) has a malformed bypass list"
        elif (.bypass_actors | length) != 0 then "ruleset \($id) has bypass actors"
        else "qualifies: bypass list is empty" end
      # Hidden bypass list (GitHub omits it for a token that cannot administer rulesets, as
      # the release App cannot): GitHub must report that this token can never bypass, so the
      # unattended merge stays under the rules. Other actors are then not verified.
      elif has("current_user_can_bypass") | not then
        "ruleset \($id) bypass list is hidden from this token and GitHub reports nothing on whether this token can bypass"
      elif (.current_user_can_bypass | type) != "string" then
        "ruleset \($id) bypass list is hidden from this token and current_user_can_bypass is malformed"
      elif .current_user_can_bypass != "never" then
        "ruleset \($id) bypass list is hidden from this token and this token can bypass (\(.current_user_can_bypass))"
      else "qualifies: bypass list is hidden from this token; GitHub reports this token can never bypass" end' <<<"$ruleset" 2>/dev/null); then
      seen+=("ruleset $id could not be parsed"); continue
    fi
    if [[ "$why" == "qualifies: "* && "$why" != *$'\n'* ]]; then
      echo "ruleset $id ${why}" >&2
      return 0
    fi
    seen+=("${why:-ruleset $id gave no verdict}")
  done
  local detail=""
  [ "${#seen[@]}" -eq 0 ] || detail=" ($(IFS=';'; echo "${seen[*]}" | sed 's/;/; /g'))"
  echo "no active ruleset that the merging token cannot bypass requires a pull request and an up-to-date \`$REQUIRED_CHECK\` from GitHub Actions$detail"
  return 1
}

# conflict_issue NAME: the open sync-conflict issue for feature/NAME, or empty.
conflict_issue() {
  gh_issues issue list --repo "$REPO" --state open --label sync-conflict --search "\"feature/$1\" in:title" \
    --json number,title --jq ".[] | select(.title == \"Sync conflict: feature/$1\") | .number" | head -n 1
}

for name in "${branches[@]}"; do
  [ -n "$name" ] || continue
  feature="feature/$name"
  sync="feature-sync/$name"
  head=$(git rev-parse "refs/remotes/origin/$feature")
  # A branch that shares no history with main cannot be synced by a merge; that is no file
  # conflict for an issue, but a branch to archive or rebuild from main.
  if ! git merge-base "$main" "$head" >/dev/null 2>&1; then
    summary "$feature shares no history with main; skipped. Archive it, or rebuild it from main."
    echo "::warning::$feature shares no history with main; skipped"
    continue
  fi
  # A branch whose head is already on main has landed: merging main into it would only open a
  # pull request that brings the branch up to main. Close a sync pull request left from before
  # (only the bot's own) and point at retiring the branch.
  if git merge-base --is-ancestor "$head" "$main"; then
    summary "$feature is fully on main; nothing to sync. Retire it (rename it to feature-old/$name, or delete it)."
    read -r pr _ cross is_bot _ < <(gh pr list --repo "$REPO" --state open --base "$feature" --head "$sync" \
      --json number,headRefOid,isCrossRepository,author,labels --jq "$PR_FIELDS") || true
    if [ -n "${pr:-}" ] && [ "$cross" = "false" ] && [ "$is_bot" = "true" ]; then
      gh pr close "$pr" --repo "$REPO" --delete-branch \
        --comment "\`$feature\` is already fully on main, so there is nothing left to sync. Closed by Feature sync." >/dev/null
      summary "$feature: closed sync #$pr."
    fi
    issue=$(conflict_issue "$name")
    [ -z "$issue" ] || gh_issues issue close "$issue" --repo "$REPO" --comment "$feature is fully on main." >/dev/null
    continue
  fi
  if git merge-base --is-ancestor "$main" "$head"; then
    summary "$feature already contains main."
    issue=$(conflict_issue "$name")
    [ -z "$issue" ] || gh_issues issue close "$issue" --repo "$REPO" --comment "$feature now contains main." >/dev/null
    continue
  fi

  # An open sync pull request at a still-current head: merge it once the required CI passed on
  # exactly that head and the head is exactly the bot's merge of the feature head and main.
  read -r pr pr_head cross is_bot labels < <(gh pr list --repo "$REPO" --state open --base "$feature" --head "$sync" \
    --json number,headRefOid,isCrossRepository,author,labels \
    --jq "$PR_FIELDS") || true
  # The main commit it merges: the current one, or, once main has moved on, the one it was built
  # from if it can be merged now. Main moves on most days, and CI ends hours after this run, so
  # without that a green sync was rebuilt every night and never merged. The next run brings the rest.
  synced=""
  if [ -n "${pr:-}" ] && git cat-file -e "$pr_head^{commit}" 2>/dev/null && git merge-base --is-ancestor "$head" "$pr_head"; then
    if git merge-base --is-ancestor "$main" "$pr_head"; then
      synced=$main
    elif [ "${AUTO_MERGE:-}" = "true" ] && older=$(git rev-parse -q --verify "$pr_head^2") &&
      git merge-base --is-ancestor "$older" "$main" &&
      candidate_problem "$pr_head" "$head" "$older" "$cross" "$is_bot" >/dev/null &&
      [ "$(ci_verdict "$pr" "$pr_head")" = "green" ] && ruleset_problem "$feature" >/dev/null 2>&1; then
      synced=$older
    fi
  fi
  if [ -n "$synced" ]; then
    if ! problem=$(candidate_problem "$pr_head" "$head" "$synced" "$cross" "$is_bot"); then
      summary "$feature: sync #$pr is not the expected merge ($problem); left open and not merged."
      echo "::warning::$feature: sync #$pr is not the expected merge: $problem"
      if [[ ",$labels," != *",sync-conflict,"* ]]; then
        gh pr comment "$pr" --repo "$REPO" --body "Feature sync will not merge this pull request: $problem. Its head must be exactly the bot's clean merge of \`$feature\` (\`$head\`) and main (\`$synced\`). Check what changed, then close it (the next sync opens a fresh one) or merge it by hand." >/dev/null
        gh pr edit "$pr" --repo "$REPO" --add-label sync-conflict >/dev/null
      fi
      continue
    fi
    verdict=$(ci_verdict "$pr" "$pr_head")
    case "$verdict" in
      green)
        if [ "${AUTO_MERGE:-}" != "true" ]; then
          summary "$feature: sync #$pr passed CI; unattended merging is off (FEATURE_SYNC_AUTO_MERGE), so it waits for a person."
        elif ! problem=$(ruleset_problem "$feature"); then
          summary "$feature: sync #$pr passed CI, but $problem, so it is not merged unattended."
          echo "::warning::$feature: $problem"
        elif [ "$(gh api "repos/$REPO/git/ref/heads/$feature" --jq .object.sha)" != "$head" ]; then
          # The CI above proves the tree of this head on top of the feature head it was built on.
          summary "$feature: moved since sync #$pr was checked; the next run rebuilds it."
        else
          gh pr merge "$pr" --repo "$REPO" --merge --match-head-commit "$pr_head" >/dev/null
          summary "$feature: merged sync #$pr."
        fi ;;
      pending*) summary "$feature: sync #$pr is waiting for its checks (${verdict#pending: })." ;;
      *) summary "$feature: sync #$pr is not mergeable (${verdict#failing: }); its owner looks at it." ;;
    esac
    continue
  fi

  git checkout -q -B "$sync" "$head"
  if ! git merge -q --no-ff --no-edit -m "sync: merge main into $feature" "$main" >/dev/null 2>&1; then
    files=$(git diff --name-only --diff-filter=U | sed 's/^/- `/; s/$/`/')
    git merge --abort || true
    body=$(printf 'main (`%s`) does not merge cleanly into `%s` (`%s`). Conflicting files:\n\n%s\n\nThe workstream owner merges main into the branch by hand (a pull request into `%s`); the next clean nightly sync closes this issue.' \
      "$main" "$feature" "$head" "${files:-- (none listed)}" "$feature")
    issue=$(conflict_issue "$name")
    if [ -n "$issue" ]; then
      gh_issues issue comment "$issue" --repo "$REPO" --body "$body" >/dev/null
    else
      gh_issues issue create --repo "$REPO" --title "Sync conflict: $feature" --label sync-conflict --body "$body" >/dev/null
    fi
    summary "$feature: main conflicts; reported."
    continue
  fi
  # The sync branch is the bot's own and is rebuilt from the feature head every time.
  git push -q -f origin "HEAD:refs/heads/$sync"
  if [ -z "${pr:-}" ]; then
    gh pr create --repo "$REPO" --base "$feature" --head "$sync" --label no-changelog \
      --title "sync: merge main into $feature" \
      --body "Merges main (\`$main\`) into \`$feature\` so the workstream stays current. Opened by the Feature sync workflow, which merges it with a merge commit once its checks pass. Nothing else changes." >/dev/null
    summary "$feature: opened a sync pull request."
  else
    summary "$feature: refreshed sync #$pr."
  fi
  issue=$(conflict_issue "$name")
  [ -z "$issue" ] || gh_issues issue close "$issue" --repo "$REPO" --comment "main merges cleanly into $feature again." >/dev/null
done
