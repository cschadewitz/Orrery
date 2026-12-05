# Shared by the cutover scripts in tools/rename/ (sourced, never run). See tools/rename/README.md.
#
# Every script takes --dry-run, which prints each change instead of making it, and is idempotent:
# it reads the current state first and changes only what is not yet as it should be. Each change
# made is appended to the cutover log (CUTOVER_LOG, default ./cutover-log.json), one JSON object
# per line with the state before it, so rollback.sh can undo it in reverse order.
#
# Commands come from PATH (gh, curl, az, git, jq, node), so the tests put stubs first in PATH.
# Nothing here holds a secret: Cloudflare is reached with $CLOUDFLARE_API_TOKEN, GitHub with gh's
# own login, Azure with az's.

set -euo pipefail

OWNER="${CUTOVER_OWNER:-cschadewitz}"
OLD_REPO="Project_Orca"
NEW_REPO="Orrery"
OLD_INFRA="Project_Orca_Infra"
NEW_INFRA="Orrery-Infra"
DOCS_HOST="docs.orrery-control.dev"
DOCS_ZONE="orrery-control.dev"
SITE_ZONE="orrery-control.com"
FEED_HOST="feed.orrery-control.com"
FEED_WORKER="orca-desktop-feed"
PAGES_PROJECT="orrery-docs"
# The Entra federated credentials the repository rename must re-point, named explicitly because
# GitHub's OIDC subject carries the repository NAME beside its ids: the infra app's and the
# Windows signing app's. Comma-separated `<application id>=<repository>:<environment>`, for
# example `<infra app id>=Project_Orca_Infra:production,<signing app id>=Project_Orca:windows-signing`.
# The ids come from the operator at run time and are never committed.
AZURE_TARGETS="${CUTOVER_AZURE_TARGETS:-}"
# The workflow identities that sign in to Azure, each of which must be a target: the infra
# repository's Terraform (environment production) and this repository's Windows signing
# (windows-signed.yml, environment windows-signing). A plan missing one is incomplete.
REQUIRED_AZURE_IDENTITIES="$OLD_INFRA:production $OLD_REPO:windows-signing"
OIDC_ISSUER="https://token.actions.githubusercontent.com"
OIDC_AUDIENCE="api://AzureADTokenExchange"
CF_API="${CLOUDFLARE_API_BASE:-https://api.cloudflare.com/client/v4}"
CUTOVER_LOG="${CUTOVER_LOG:-$PWD/cutover-log.json}"
DRY_RUN=0
FAILED=0

say() { printf '%s\n' "$*"; }
step() { printf '\n== %s\n' "$*"; }
die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}
ok() { printf '  ok    %s\n' "$*"; }
bad() {
  printf '  FAIL  %s\n' "$*"
  FAILED=1
}
todo() { printf '  TODO  %s\n' "$*"; }

# Parses --dry-run and passes everything else back in REST.
REST=()
parse_common() {
  REST=()
  for arg in "$@"; do
    case "$arg" in
      --dry-run) DRY_RUN=1 ;;
      *) REST+=("$arg") ;;
    esac
  done
}

# The report goes to fd 3 (the script's stdout), so `out=$(change ...)` captures only the command.
exec 3>&1

# change DESCRIPTION -- COMMAND...: runs COMMAND, or only prints it with --dry-run.
change() {
  local what="$1"
  shift
  [[ "$1" == "--" ]] && shift
  if ((DRY_RUN)); then
    printf '  would %s\n' "$what" >&3
    printf '        $ %s\n' "$*" >&3
    return 0
  fi
  printf '  do    %s\n' "$what" >&3
  "$@"
}

# record KIND JSON: appends one undo record to the cutover log (not in a dry run).
record() {
  ((DRY_RUN)) && return 0
  jq -cn --arg kind "$1" --argjson data "$2" --arg at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    '{at: $at, kind: $kind} + $data' >>"$CUTOVER_LOG"
}

# GitHub: `gh api`, JSON out. ghq PATH prints the body, or nothing and status 1 when it is not there.
ghq() { gh api "$@" 2>/dev/null; }

# Cloudflare: cf METHOD PATH [JSON]. Prints the response body; fails unless .success is true.
cf() {
  local method="$1" path="$2" body="${3:-}"
  [[ -n "${CLOUDFLARE_API_TOKEN:-}" ]] || die "CLOUDFLARE_API_TOKEN is not set"
  local args=(-sS -X "$method" "$CF_API$path" -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN"
    -H "Content-Type: application/json")
  [[ -n "$body" ]] && args+=(--data "$body")
  local out
  out=$(curl "${args[@]}") || return 1
  printf '%s' "$out"
  jq -e '.success == true' >/dev/null <<<"$out"
}

zone_id() {
  cf GET "/zones?name=$1" | jq -r '.result[0].id // empty'
}

account_id() {
  [[ -n "${CLOUDFLARE_ACCOUNT_ID:-}" ]] || die "CLOUDFLARE_ACCOUNT_ID is not set"
  printf '%s' "$CLOUDFLARE_ACCOUNT_ID"
}

# azure_plan: resolves and validates every Azure target, writing nothing. Fills
#   AZURE_PLAN      one line per credential still to update: app, credential id, before, after,
#                   update parameters (tab-separated)
#   AZURE_DONE      credentials that already name the new repository
#   AZURE_PROBLEMS  why the plan cannot be trusted; any entry means stop before the first write
#   AZURE_SUBJECTS  "<application id> <subject>" for every old and new subject a target expects
#                   (preflight's inventory skips exactly those)
# Every identity in REQUIRED_AZURE_IDENTITIES must be covered by a target.
# A target is the credential on exactly that application whose subject is exactly
# repo:OWNER@<owner id>/<repository>@<repository id>:environment:<environment> (the ids read from
# GitHub), issued by GitHub Actions for the token-exchange audience. Every other credential is
# left alone; a failed read, a missing or ambiguous match or an unexpected issuer is a problem.
azure_plan() {
  AZURE_PLAN=()
  AZURE_DONE=()
  AZURE_PROBLEMS=()
  AZURE_SUBJECTS=()
  if [[ -z "$AZURE_TARGETS" ]]; then
    AZURE_PROBLEMS+=("CUTOVER_AZURE_TARGETS is not set: list <application id>=<repository>:<environment> for the infra app and the Windows signing app")
    return 0
  fi
  if ! command -v az >/dev/null; then
    AZURE_PROBLEMS+=("az is not installed here")
    return 0
  fi
  local entries entry app repo environment renamed info owner_id repo_id before after shown credentials matches count credential seen=" "
  local identity covered=" "
  IFS=',' read -r -a entries <<<"$AZURE_TARGETS"
  for entry in "${entries[@]}"; do
    entry="${entry//[[:space:]]/}"
    [[ -z "$entry" ]] && continue
    if [[ ! "$entry" =~ ^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})=([A-Za-z0-9_.-]+):([A-Za-z0-9_.-]+)$ ]]; then
      AZURE_PROBLEMS+=("target '$entry' is not <application id>=<repository>:<environment>")
      continue
    fi
    app="${BASH_REMATCH[1],,}"
    repo="${BASH_REMATCH[2]}"
    environment="${BASH_REMATCH[3]}"
    case "$repo" in
      "$OLD_REPO") renamed="$NEW_REPO" ;;
      "$OLD_INFRA") renamed="$NEW_INFRA" ;;
      *)
        AZURE_PROBLEMS+=("target $app: $repo is not $OLD_REPO or $OLD_INFRA")
        continue
        ;;
    esac
    if [[ "$seen" == *" $app=$repo:$environment "* ]]; then
      AZURE_PROBLEMS+=("target $app=$repo:$environment is listed twice")
      continue
    fi
    seen+="$app=$repo:$environment "
    covered+="$repo:$environment "
    # The old name keeps resolving to the same repository after the rename (GitHub redirects).
    if ! info=$(ghq "repos/$OWNER/$repo") || [[ "$(jq -r '.owner.login // empty' <<<"$info" | tr '[:upper:]' '[:lower:]')" != "$(tr '[:upper:]' '[:lower:]' <<<"$OWNER")" ]]; then
      AZURE_PROBLEMS+=("$OWNER/$repo is not readable as $OWNER's repository")
      continue
    fi
    owner_id=$(jq -r '.owner.id // empty' <<<"$info")
    repo_id=$(jq -r '.id // empty' <<<"$info")
    if [[ ! "$owner_id" =~ ^[0-9]+$ || ! "$repo_id" =~ ^[0-9]+$ ]]; then
      AZURE_PROBLEMS+=("$OWNER/$repo: no owner or repository id")
      continue
    fi
    before="repo:$OWNER@$owner_id/$repo@$repo_id:environment:$environment"
    after="repo:$OWNER@$owner_id/$renamed@$repo_id:environment:$environment"
    AZURE_SUBJECTS+=("$app $before" "$app $after")
    if ! shown=$(az ad app show --id "$app" --query appId -o tsv 2>/dev/null) || [[ "${shown,,}" != "$app" ]]; then
      AZURE_PROBLEMS+=("Entra application $app is not readable (az login to the right tenant?)")
      continue
    fi
    if ! credentials=$(az ad app federated-credential list --id "$app" -o json 2>/dev/null) ||
      ! jq -e 'type == "array"' >/dev/null 2>&1 <<<"$credentials"; then
      AZURE_PROBLEMS+=("cannot list the federated credentials of $app")
      continue
    fi
    matches=$(jq -c --arg before "$before" --arg after "$after" '[.[] | select(.subject == $before or .subject == $after)]' <<<"$credentials")
    count=$(jq length <<<"$matches")
    if ((count != 1)); then
      AZURE_PROBLEMS+=("$app: expected one credential with subject $before (or already $after), found $count")
      continue
    fi
    credential=$(jq -c '.[0]' <<<"$matches")
    if [[ "$(jq -r .issuer <<<"$credential")" != "$OIDC_ISSUER" ]] ||
      ! jq -e --arg aud "$OIDC_AUDIENCE" '(.audiences // []) | index($aud) != null' >/dev/null <<<"$credential"; then
      AZURE_PROBLEMS+=("$app credential $(jq -r .name <<<"$credential"): issuer or audience is not GitHub Actions' token exchange")
      continue
    fi
    if [[ "$(jq -r .subject <<<"$credential")" == "$after" ]]; then
      AZURE_DONE+=("$app $(jq -r .name <<<"$credential"): $after")
      continue
    fi
    AZURE_PLAN+=("$(printf '%s\t%s\t%s\t%s\t%s' "$app" "$(jq -r .id <<<"$credential")" "$before" "$after" \
      "$(jq -c --arg subject "$after" '{name, issuer, subject: $subject, audiences, description} | with_entries(select(.value != null))' <<<"$credential")")")
  done
  for identity in $REQUIRED_AZURE_IDENTITIES; do
    [[ "$covered" == *" $identity "* ]] ||
      AZURE_PROBLEMS+=("no target for $identity: every workflow that signs in to Azure must be listed in CUTOVER_AZURE_TARGETS")
  done
}
