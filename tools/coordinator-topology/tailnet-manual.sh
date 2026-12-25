#!/usr/bin/env bash
# The tailnet row of the coordinator's topology matrix (#1902, C4.6): a coordinator daemon dialling a
# linked daemon over a tailnet-bound `remotes[]` entry, on two machines of the person's own tailnet.
# CI runs the same steps on a tailnet of its own (packages/cli/test/coordinator-tailnet-1902.test.ts);
# this covers what that cannot: Tailscale's own control service and, with --ask, a real agent. docs/MULTI-MACHINE.md ("Coordinator topologies")
# lists what it proves and where a run is recorded.
#
# Run it on the coordinator's machine, in the workspace of the daemon that hosts the coordinator:
#
#   tools/coordinator-topology/tailnet-manual.sh <remote-id> [--ask]
#
#   <remote-id>  a `remotes[]` id bound to a tailnet node (`tailnet: { node: <stable node ID> }`) and
#                listed under `coordinator.linkedDaemons`; the remote runs Tailscale SSH and an
#                `orrery serve` of the same release with ORRERY_INCUBATING=coordinator-remote.
#   --ask        also ask this daemon's coordinator (its configured agent, a real model, which spends
#                that agent's usage) to list the remote's runs. Off by default.
#
# Before it: `experimental: { tailnet-hosts: true, coordinator: true }` in this workspace's
# orrery.config.yaml, and ORRERY_INCUBATING=coordinator-remote (the coordinator's remote use, still
# incubating) in this shell and in this daemon's environment; the daemon running.
#
# Steps, each stopping the run on failure:
#
#   enroll     `orrery remote enroll <id> --coordinator --tailnet`: the host keys the tailnet
#              advertises for that node are pinned, and the remote's CLI issues the coordinator
#              credential over that ssh.
#   reachable  `orrery coordinator daemons --json` lists the remote as a `dial` link, reachable, with
#              its protocol and its credential's expiry. Its tools must include `list_runs` and
#              each be in the reviewed read-only inventory in daemon-row.mjs; a missing or empty
#              tool list, or any tool outside it, fails the step.
#   away       the person takes the remote off the tailnet (asleep, or `tailscale down` there); the
#              list then says unreachable with when it was last heard, never an empty daemon.
#   back       the person brings it back; the list says reachable again, with no new enrollment,
#              and its tools pass the same read-only check.
#   ask        (with --ask) one question to the coordinator about the remote's runs; the person
#              checks the answer names them, after approving the first use in the app or with
#              `orrery coordinator chat`.
#
# It prints a record to paste into the tracking issue as the recorded manual run. The record holds
# the date, the release, the protocol and what each step showed; it holds no host name, address,
# node ID, key, credential id or token.
set -euo pipefail

usage() {
  sed -n '2,/^set -euo/p' "$0" | sed -e '$d' -e 's/^# \{0,1\}//'
  exit 2
}

REMOTE="${1:-}"
[[ -n "$REMOTE" && "$REMOTE" != -* ]] || usage
shift
ASK=0
for arg in "$@"; do
  case "$arg" in
    --ask) ASK=1 ;;
    *) usage ;;
  esac
done

ORRERY="${ORRERY:-orrery}"
command -v "$ORRERY" >/dev/null || { echo "no orrery on PATH (set ORRERY=<path to the CLI>)" >&2; exit 2; }
case ",${ORRERY_INCUBATING:-}," in
  *,coordinator-remote,* | *,all,*) ;;
  *) echo "set ORRERY_INCUBATING=coordinator-remote in this shell (and in the daemon's environment)" >&2; exit 2 ;;
esac

STARTED="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
RECORD=()
note() { RECORD+=("$1"); echo "  $1"; }
fail() { echo "FAILED at $1" >&2; printf '%s\n' "${RECORD[@]}" >&2; exit 1; }

# The linked daemon's row from `coordinator daemons --json`, as `field=value` lines, without the
# route: only what the record may hold. daemon-row.mjs (tested in
# tools/test/coordinator-topology-daemon-row-1902.test.js) sets `readOnly=true` only when the row
# advertises `list_runs` and every tool it advertises is in its reviewed read-only inventory; a
# missing or empty list, or any other tool, is `readOnly=false` with the reason in `toolsProblem`.
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
row() {
  "$ORRERY" coordinator daemons --json | node "$HERE/daemon-row.mjs" "$REMOTE"
}
field() { sed -n "s/^$1=//p" <<<"$2"; }

# The list reuses a probe younger than its freshness window (10 s): wait past it before reading a change.
settle() { sleep 15; }

echo "enroll: $REMOTE for the coordinator, with the keys the tailnet advertises"
"$ORRERY" remote enroll "$REMOTE" --coordinator --tailnet --json >/dev/null || fail enroll
note "enroll: ok (coordinator preset, tailnet-advertised host keys)"

echo "reachable: the linked daemon as the coordinator lists it"
now="$(row)"
[[ "$(field listed "$now")" == yes ]] || fail "reachable (not listed: is it under coordinator.linkedDaemons?)"
[[ "$(field link "$now")" == dial && "$(field reachable "$now")" == true ]] || fail "reachable ($now)"
[[ "$(field readOnly "$now")" == true ]] || fail "reachable (tools not proven read-only: $(field toolsProblem "$now"))"
note "reachable: dial, protocol $(field protocol "$now"), credential expires $(field credentialExpiresAt "$now"), $(field tools "$now") tools, all in the reviewed read-only inventory, list_runs among them"
heard="$(field lastHeardAt "$now")"

echo
echo "away: take the remote off the tailnet now (put it to sleep, or run 'tailscale down' on it),"
read -r -p "      then press Enter. " _
settle
now="$(row)"
[[ "$(field reachable "$now")" == false ]] || fail "away (still reachable: $now)"
[[ "$(field lastHeardAt "$now")" != never ]] || fail "away (no time it was last heard)"
note "away: unreachable, last heard $(field lastHeardAt "$now") (was $heard), problem $(field problem "$now")"

echo
echo "back: bring the remote back onto the tailnet (wake it, or 'tailscale up --ssh' on it),"
read -r -p "      then press Enter. " _
settle
now="$(row)"
[[ "$(field reachable "$now")" == true ]] || fail "back (still unreachable: $now)"
[[ "$(field readOnly "$now")" == true ]] || fail "back (tools not proven read-only: $(field toolsProblem "$now"))"
note "back: reachable again, with no new enrollment, $(field tools "$now") tools, all in the reviewed read-only inventory"

if [[ "$ASK" == 1 ]]; then
  echo
  echo "ask: one question to this daemon's coordinator (its real agent; this spends its usage)."
  echo "     Approve the first use of $REMOTE when the card appears, then ask again in the same thread."
  "$ORRERY" coordinator chat --title "topology matrix #1902" --message "List the runs on linked daemon $REMOTE." || fail ask
  read -r -p "      Did the coordinator list the remote's runs, labelled with $REMOTE? [y/N] " answer
  [[ "$answer" == y || "$answer" == Y ]] || fail ask
  note "ask: the coordinator listed the remote's runs, labelled with the linked daemon"
fi

echo
echo "---- record for the tracking issue (#1902) ----"
echo "Tailnet row, manual run: $STARTED"
echo "Orrery: $("$ORRERY" --version 2>/dev/null | head -n 1)"
printf -- '- %s\n' "${RECORD[@]}"
