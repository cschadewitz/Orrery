/**
 * Claude Code on an SSH host through the Claude Agent SDK (#1130).
 *
 * The SDK and Orrery's permission bridge stay in the daemon; only `claude` runs on the other
 * machine, started over the host's own SSH configuration (identity file, port, login shell) the
 * way the ACP route starts an agent there, with the SDK's stream-json on the connection's stdin
 * and stdout. It runs as the person's own login on that machine, with the Claude Code and
 * sign-in found there. Orrery reads no credentials there and offers no login: an unauthenticated
 * `claude` is refused with `claude auth login` guidance that names the host. The host must be
 * Linux (ownership below reads `/proc`) with bash as the remote shell (the relay below uses
 * `read -t`) and `flock` (util-linux); anything else is refused before `claude` starts.
 *
 * **No value in an argument list.** The remote command line holds names, the directory, the
 * command and its arguments, never an environment value: Orrery writes each value to the
 * connection's stdin first (`NAME base64`, then an end line), and the remote shell reads and
 * exports them with builtins (`read`, `export`; `base64 -d` reads its input from a pipe)
 * before `claude` starts. So a value appears in no process's arguments on either machine, and
 * in no error or log Orrery writes.
 *
 * **Ownership is a marker, not a number.** Every process of a launch carries
 * `ORRERY_CLAUDE_SDK_LAUNCH=<token>` in its environment, the token unique to that launch. A stop
 * (by the host or by Orrery) signals a process only after reading that marker in its
 * `/proc/<pid>/environ`, immediately before the signal, so a reused pid or group id, or another
 * launch's process, is never signalled. A process that clears its own environment is not
 * followed.
 *
 * **One supervisor, explicit states.** Each launch has a state file on the host (`starting`,
 * `admitted`, `running`, `stopping`, `stopped`, `done`; see `supervisorFunctions`) that is
 * written only while holding the launch's lock (`flock`).
 * The remote shell holds the lock from before `claude` starts until `claude` carries the
 * marker, and again while it stops what `claude` left; a stop (Orrery's, or the host's own)
 * holds it while it marks the launch `stopping` and kills what carries the marker. So a stop
 * never runs while a launch is started but not yet visible, and a launch a stop overtook never
 * starts. `stopped` and `done` are written only on evidence that no marked process runs or
 * can start (after a normal close, below, that `claude` itself does not); otherwise it stays `stopping`, the stop is reported unconfirmed, and the watchdog
 * keeps trying (`claudeSdkRemoteScript`, `claudeSdkRemoteStopScript`).
 *
 * **The host stops it by itself.** `claude`'s stdin comes through a relay in the remote shell,
 * which forwards Orrery's lines, drops Orrery's heartbeat (`CLAUDE_SDK_REMOTE_PING`, every
 * `heartbeat.intervalMs` while the input is between lines), and records a beat for every line it
 * reads. A watchdog, a separate process that forwards nothing, stops the launch as a stop does
 * when no beat is recorded for `heartbeat.timeoutS` (Orrery unreachable, the connection silently
 * gone, or a `claude` that stopped reading so the relay is stuck writing to it), or
 * `heartbeat.graceS` after the input ended (Orrery closed it, or the connection did). Its
 * deadlines are elapsed time (`/proc/uptime`), not the wall clock. None of this needs a
 * connection back, and the relay and the watchdog end by themselves once the launch is `done`
 * or `stopped`.
 *
 * **A normal close leaves what `claude` started (#1952).** As on Orrery's own machine (#1951), a
 * dev server or a watcher goes on. Orrery says so with a line on the input just before it ends it
 * (`CLAUDE_SDK_REMOTE_LEAVE`), which the relay records. Only then does the host end `claude`
 * alone (`orrery_leave`). Without that line, every end stops everything: a connection that was lost, a
 * heartbeat that stopped, a session that failed, and a `claude` that ended by itself, which the host
 * cannot tell from one that crashed. What is left running is no longer watched by anything.
 *
 * **Orrery confirms it.** After every session end Orrery also runs the stop over a new SSH
 * connection and checks that no marked process of the launch runs, or after a normal close that
 * `claude` itself does not (`ClaudeSdkRemoteLaunch.stop`). A stop
 * that cannot be confirmed (the host unreachable, the lock not free in time) is not reported as
 * closure: the session's `terminated` rejects with reason `remote-cleanup-unconfirmed`, and the
 * host's own heartbeat stop is what remains.
 *
 * What "confirmed" covers is the supervised processes, those that carry the marker: a
 * descendant that drops it from its environment is not one, and an empty scan says nothing
 * about it. A host that crashes is not covered either. A stop that cannot show that no marked
 * process runs and none can start (a state record it cannot read or write included) leaves the
 * launch `stopping` or as it was, and reports it unconfirmed.
 *
 * What does not hold on that machine yet, and so is refused or left out:
 * - The pre-tool hook's qualification (`nativeToolHook: experimental`) is refused on any
 *   non-local host by the session factory, as on the ACP route: the image there is not attested.
 * - Secret references are read only on Orrery's own machine (`claudeSdkSecrets`), so an agent
 *   with one is refused on an SSH host.
 * - The bridge cannot check a call's directory on that machine, so no rule allows a call that
 *   runs there: each is a person's to allow (`remoteWorkspace` in the bridge), and deny rules
 *   and protected paths apply as everywhere.
 *
 * The environment handed to `claude` is only what the session sets (the agent's own `env`,
 * what Orrery adds, and the SDK's own variables), on top of the remote login shell's. None of the
 * daemon's environment crosses. Withheld names are unset there before `claude` starts.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { randomBytes } from "node:crypto";
import { Writable } from "node:stream";
import { CLAUDE_SDK_DEFAULT_COMMAND, isSecretRef, OrreryError, type AgentSpec } from "@orrery/core";
import { shellQuote } from "../host.js";
import type { SshHost } from "../hosts/ssh-host.js";
import {
  CLAUDE_SDK_PREFLIGHT_TIMEOUT_MS,
  isClaudeCredentialVariable,
  probeClaude,
  runBounded,
  type BoundedResult,
  type ClaudeSdkPreflight,
} from "./launch.js";

const VARIABLE = /^[A-Za-z_][A-Za-z0-9_]*$/;
const TOKEN = /^[0-9a-f]{32}$/;
/** The line that ends the environment Orrery writes to stdin before `claude` starts. */
export const CLAUDE_SDK_REMOTE_ENV_END = "Orrery-CLAUDE-SDK-ENV-END";
/** Orrery's heartbeat line on `claude`'s input, which the remote relay drops. */
export const CLAUDE_SDK_REMOTE_PING = "Orrery-CLAUDE-SDK-PING";
/** Orrery's line that the end of the input is a normal close, which the remote relay drops too. */
export const CLAUDE_SDK_REMOTE_LEAVE = "Orrery-CLAUDE-SDK-LEAVE";
/** The environment marker every process of a launch carries. */
export const CLAUDE_SDK_LAUNCH_VARIABLE = "ORRERY_CLAUDE_SDK_LAUNCH";
/** Where the remote shell keeps each launch's state files, under the remote `$HOME`. */
const STATE_DIR = '"$HOME/.cache/orrery/claude-sdk"';
/** How long the stop's own SSH connection may take beyond the host's connect timeout: the lock's wait, the kills, a margin. */
const STOP_MARGIN_MS = 30_000;
/** How long a script waits for a launch's lock, in seconds; no holder keeps it longer than about fifteen. */
const LOCK_WAIT_S = 20;
/** How many tenths of a second admission waits for `claude` to carry the marker. */
const ADMIT_TRIES = 100;
/** How many tenths of a second a `claude` closed alone has to exit on SIGTERM, and then on SIGKILL. */
const LEAVE_TRIES = { term: 20, kill: 50 } as const;
/** Exit codes the remote scripts use. */
const EXIT = { refused: 125, unsupported: 126, missing: 127, stopped: 137, survived: 4, busy: 5, state: 6 } as const;

/** The host-side stop when Orrery goes silent: a heartbeat this often, given up after `timeoutS`. */
export interface ClaudeSdkRemoteHeartbeat {
  intervalMs: number;
  timeoutS: number;
  /** After the input ends, how long `claude` has to exit before the host stops it. */
  graceS: number;
}
export const CLAUDE_SDK_REMOTE_HEARTBEAT: ClaudeSdkRemoteHeartbeat = { intervalMs: 5_000, timeoutS: 30, graceS: 10 };

export interface ClaudeSdkSshPreflightOptions {
  host: SshHost;
  agent: Pick<AgentSpec, "id" | "command" | "env">;
  /** The working directory on that machine. */
  cwd: string;
  /** What Orrery adds to the session's environment. */
  orreryEnv?: Readonly<Record<string, string>>;
  /** Names unset on that machine before `claude` runs. */
  withheldEnv?: readonly string[];
  timeoutMs?: number;
  signal?: AbortSignal | undefined;
}

/**
 * The remote session's environment: the agent's literal `env` and what Orrery adds, without
 * Claude credential variables Orrery itself would carry (a person's own `env` keeps theirs) and
 * without the withheld names.
 */
export function claudeSdkRemoteEnvironment(
  agent: Pick<AgentSpec, "id" | "env">,
  orreryEnv: Readonly<Record<string, string>> = {},
  withheld: readonly string[] = [],
): Record<string, string> {
  const unset = new Set(withheld.map((k) => k.toUpperCase()));
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(orreryEnv))
    if (!isClaudeCredentialVariable(k) && !unset.has(k.toUpperCase())) env[k] = v;
  for (const [k, v] of Object.entries(agent.env)) {
    if (isSecretRef(v) || typeof v !== "string")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agent.id} takes ${k} from a secret reference; with driver: claude-agent-sdk secrets are read only on Orrery's own machine.`,
        { agentId: agent.id, variable: k },
      );
    env[k] = v;
  }
  return env;
}

function checkNames(agentId: string, hostId: string, names: readonly string[]): void {
  for (const name of names)
    if (!VARIABLE.test(name) || name === CLAUDE_SDK_LAUNCH_VARIABLE)
      throw new OrreryError(
        "CONFIG_INVALID",
        `agent ${agentId}: environment variable name '${name}' cannot be set on host '${hostId}'`,
        { agentId, hostId },
      );
}

/**
 * What Orrery writes to stdin before anything else: one `NAME base64(value)` line per variable,
 * then the end line. The remote shell reads exactly this much and leaves the rest for `claude`.
 */
export function claudeSdkRemoteEnvInput(env: Readonly<Record<string, string>>): string {
  const lines = Object.entries(env).map(([k, v]) => `${k} ${Buffer.from(v, "utf8").toString("base64")}\n`);
  return `${lines.join("")}${CLAUDE_SDK_REMOTE_ENV_END}\n`;
}

/** A fresh launch token: names this launch's marker and state files on the host. */
export function claudeSdkRemoteToken(): string {
  return randomBytes(16).toString("hex");
}

function checkToken(token: string): void {
  if (!TOKEN.test(token)) throw new OrreryError("INTERNAL", "a remote launch token must be 32 lowercase hex digits");
}

/**
 * The supervisor's shell functions, shared by the launch, the watchdog and the stop. Each launch
 * has a state file (`<token>.state`) written only while holding its lock (`<token>.lock`,
 * `flock`), and every process it starts carries its marker. The states:
 * - `starting`: admission began; `claude` may not start yet (its process waits for `admitted`).
 * - `admitted <pid> <start>`: the one process that may start `claude`, named by pid and
 *   `/proc` start time, is allowed to.
 * - `running <pid> <start>`: that process carries the marker, or has exited.
 * - `stopping [<pid> <start>]`: a stop was asked for and is not confirmed yet.
 * - `stopped`: a stop confirmed that no marked process runs and nothing can start.
 * - `done`: `claude` exited and the launch confirmed that nothing of it is left, or what it started was
 *   left running on purpose.
 * - `orrery_own` prints the pid of every process carrying the marker; `orrery_reap` signals each
 *   one (after reading the marker again) until none is left, failing when one outlives about
 *   five seconds of kills.
 * - `orrery_up` reads elapsed time (`/proc/uptime`, in hundredths of a second) into `orrery_u`, so no deadline
 *   depends on the wall clock.
 * - `orrery_state` reads and checks the record into `orrery_st` (a pid into `orrery_sp`, its start
 *   time into `orrery_ss`): empty only when there is no record; one it cannot read or that is not
 *   a state is `invalid` and fails (exit 6). `orrery_set` replaces it whole (write, then rename)
 *   and fails when it cannot; every failure to read or write a transition leaves the stop
 *   unconfirmed and keeps a launch from starting.
 * - `orrery_is <pid> <start>` is true while that very process (pid and start time) runs and is
 *   not a zombie; `orrery_settle` waits, bounded, until it is gone or carries the marker.
 * - `orrery_stop`, with the lock held, takes the launch to `stopped` on evidence only, and leaves
 *   it `stopping` (exit 4) when it cannot show that nothing of it runs or can start.
 * - `orrery_leave`, with the lock held, ends a running `claude` alone, by its pid and start time
 *   (SIGTERM, then SIGKILL), and takes the launch to `done`. In any other state it is `orrery_stop`:
 *   a full stop that was asked for is finished, never weakened.
 */
function supervisorFunctions(token: string): string[] {
  return [
    `orrery_k=${CLAUDE_SDK_LAUNCH_VARIABLE}=${token}`,
    `orrery_sf="$orrery_d/${token}.state"`,
    `orrery_lk="$orrery_d/${token}.lock"`,
    `orrery_kp="$orrery_d/${token}.leave"`,
    `orrery_mine() { tr '\\000' '\\n' < "/proc/$1/environ" 2>/dev/null | grep -qxF "$orrery_k"; }`,
    `orrery_own() {`,
    `  for orrery_e in /proc/[0-9]*; do`,
    `    orrery_q=\${orrery_e#/proc/}`,
    `    orrery_mine "$orrery_q" && printf '%s\\n' "$orrery_q"`,
    `  done`,
    `  return 0`,
    `}`,
    `orrery_reap() {`,
    `  orrery_i=0`,
    `  while :; do`,
    `    orrery_any=`,
    `    for orrery_q in $(orrery_own); do`,
    `      orrery_any=1`,
    // The marker is read again right before the signal: a pid reused since the scan is not ours.
    `      orrery_mine "$orrery_q" && kill -9 "$orrery_q" 2>/dev/null`,
    `    done`,
    `    [ -z "$orrery_any" ] && return 0`,
    `    orrery_i=$((orrery_i + 1))`,
    `    [ "$orrery_i" -gt 50 ] && return ${EXIT.survived}`,
    `    sleep 0.1`,
    `  done`,
    `}`,
    `orrery_up() { IFS=' .' read -r orrery_u orrery_cs _ < /proc/uptime; orrery_u=$orrery_u$orrery_cs; }`,
    // Absent is the only empty state; a record that cannot be read, is cut short (no newline)
    // or is not one of the states is `invalid` and fails the read.
    `orrery_state() {`,
    `  orrery_st=; orrery_sp=; orrery_ss=; orrery_rest=`,
    `  [ -e "$orrery_sf" ] || [ -L "$orrery_sf" ] || return 0`,
    `  if { IFS=' ' read -r orrery_st orrery_sp orrery_ss orrery_rest < "$orrery_sf"; } 2>/dev/null; then`,
    `    case "$orrery_st:$orrery_sp:$orrery_ss:$orrery_rest" in`,
    `      starting:::|stopping:::|stopped:::|done:::) return 0 ;;`,
    `      admitted:?*:?*:|running:?*:?*:|stopping:?*:?*:)`,
    `        case $orrery_sp$orrery_ss in *[!0-9]*) ;; *) return 0 ;; esac ;;`,
    `    esac`,
    `  fi`,
    `  orrery_st=invalid; orrery_sp=; orrery_ss=`,
    `  return ${EXIT.state}`,
    `}`,
    // Replaced whole by a rename, so a reader sees the old record or the new one, never a part.
    `orrery_set() { printf '%s\\n' "$1" > "$orrery_sf.new" && mv -f "$orrery_sf.new" "$orrery_sf"; }`,
    // Field 22 of /proc/<pid>/stat, the start time, is the 20th after the command name.
    `orrery_ident() {`,
    `  orrery_z=`,
    `  { read -r orrery_z < "/proc/$1/stat"; } 2>/dev/null || return 1`,
    `  orrery_z=\${orrery_z##*) }`,
    `  set -f; set -- $orrery_z; set +f`,
    `  [ "$1" = Z ] && return 1`,
    `  orrery_id=\${20}`,
    `}`,
    `orrery_is() { [ -n "$1" ] && orrery_ident "$1" && [ "$orrery_id" = "$2" ]; }`,
    `orrery_settle() {`,
    `  orrery_j=0`,
    `  while orrery_is "$1" "$2" && ! orrery_mine "$1"; do`,
    `    orrery_j=$((orrery_j + 1))`,
    `    [ "$orrery_j" -gt ${ADMIT_TRIES} ] && return ${EXIT.survived}`,
    `    sleep 0.1`,
    `  done`,
    `  return 0`,
    `}`,
    `orrery_stop() {`,
    // A record that cannot be read names no admitted process: what is marked is killed, and
    // the stop stays unconfirmed.
    `  if ! orrery_state; then orrery_reap; return ${EXIT.state}; fi`,
    `  case $orrery_st in`,
    // Nothing admitted: no process may start claude, and none will be allowed to now.
    `    ''|starting) if ! orrery_set stopped; then orrery_reap; return ${EXIT.state}; fi`,
    `      orrery_reap && return 0`,
    `      orrery_set stopping; return ${EXIT.survived} ;;`,
    `    done|stopped) orrery_reap && return 0`,
    `      orrery_set stopping; return ${EXIT.survived} ;;`,
    `  esac`,
    // admitted, running or stopping: the one process that could still start claude is known.
    `  orrery_c="$orrery_sp $orrery_ss"`,
    `  if ! orrery_set "stopping $orrery_c"; then orrery_settle $orrery_c; orrery_reap; return ${EXIT.state}; fi`,
    `  orrery_settle $orrery_c && orrery_reap || return ${EXIT.survived}`,
    `  orrery_set stopped || return ${EXIT.state}`,
    `  return 0`,
    `}`,
    `orrery_leave() {`,
    `  orrery_state`,
    `  case $orrery_st in done) return 0 ;; running) ;; *) orrery_stop; return ;; esac`,
    `  orrery_i=0`,
    `  while orrery_is "$orrery_sp" "$orrery_ss"; do`,
    `    [ "$orrery_i" -eq 0 ] && kill -15 "$orrery_sp" 2>/dev/null`,
    `    [ "$orrery_i" -ge ${LEAVE_TRIES.term} ] && kill -9 "$orrery_sp" 2>/dev/null`,
    `    [ "$orrery_i" -ge ${LEAVE_TRIES.term + LEAVE_TRIES.kill} ] && return ${EXIT.survived}`,
    `    orrery_i=$((orrery_i + 1))`,
    `    sleep 0.1`,
    `  done`,
    `  orrery_set done || return ${EXIT.state}`,
    `}`,
  ];
}

/**
 * A launch's files are removed once it ended (`done` or `stopped`) more than a day ago; a
 * launch still starting or running keeps them. This age is the one place a wall clock is read,
 * and only for housekeeping.
 */
const TIDY = [
  `for orrery_f in "$orrery_d"/*.state; do`,
  `  [ -f "$orrery_f" ] || continue`,
  `  orrery_g=; read -r orrery_g _ < "$orrery_f"`,
  `  case $orrery_g in done|stopped) ;; *) continue ;; esac`,
  `  [ -n "$(find "$orrery_f" -mmin +1440 2>/dev/null)" ] && rm -f "\${orrery_f%.state}".*`,
  `done`,
];

/** What both scripts need on the host: bash, `/proc` and `flock`. */
const SUPPORTED = `[ -n "\${BASH_VERSION:-}" ] && [ -r /proc/self/environ ] && command -v flock >/dev/null 2>&1 || exit ${EXIT.unsupported}`;

/**
 * The remote shell script that starts `command` in `cwd`: `withheld` unset, the variables
 * `names` read from stdin (`claudeSdkRemoteEnvInput`) and exported, then the launch, as a
 * supervisor with explicit states:
 *
 * 1. **Admission**, holding the lock: a stop that came first (`stopping` or `stopped`) ends
 *    it (137) before anything starts. Otherwise `starting`, the relay and the watchdog, and the
 *    process that will become `claude`, which waits until the state names it. The shell then
 *    writes `admitted <pid> <start>`, and holds the lock until that process carries the marker
 *    or has exited, so a stop never finds a launch that is started but not yet visible, and a
 *    stop after a remote shell that died here knows which process to watch. A process that does
 *    not carry it within about ten seconds is killed by its pid, which is safe because it is the
 *    shell's own child, not yet waited for. Hangup, interrupt and terminate are deferred
 *    meanwhile. Then `running <pid> <start>`.
 * 2. **Running**: `claude`'s input through the relay; the shell waits for it.
 * 3. **End**, holding the lock: every process of the launch killed and checked gone, then
 *    `done`. After a normal close (`CLAUDE_SDK_REMOTE_LEAVE`) what `claude` started is left. When one outlives the kills the state becomes `stopping`, so the watchdog keeps
 *    trying. When a stop came first, the shell finishes it (`orrery_stop`) and exits 137.
 *
 * The watchdog stops the launch the same way under the lock (`orrery_stop`, or `orrery_leave` after a
 * normal close) when the heartbeat ends, and tries again every second while the state is `stopping`; it and the relay end by
 * themselves once the state is `done` or `stopped`, the two states that are confirmed. Exits
 * 127 when `command` is not found there, 126 on a host without bash, `/proc` or `flock`, 125
 * on input it refuses, 137 when a stop came first. Names are checked, the rest quoted; no value
 * is in it.
 */
export function claudeSdkRemoteScript(o: {
  agentId: string;
  hostId: string;
  command: string;
  args: readonly string[];
  cwd: string;
  /** The names `claudeSdkRemoteEnvInput` carries; only these are accepted from stdin. */
  names: readonly string[];
  withheld?: readonly string[] | undefined;
  token: string;
  heartbeat?: ClaudeSdkRemoteHeartbeat | undefined;
}): string {
  checkNames(o.agentId, o.hostId, [...o.names, ...(o.withheld ?? [])]);
  checkToken(o.token);
  const beat = o.heartbeat ?? CLAUDE_SDK_REMOTE_HEARTBEAT;
  if (!Number.isInteger(beat.timeoutS) || beat.timeoutS < 1 || !Number.isInteger(beat.graceS) || beat.graceS < 0)
    throw new OrreryError("INTERNAL", "a remote heartbeat timeout and grace are whole seconds");
  const accepted = o.names.length ? o.names.join("|") : "''";
  const command = shellQuote(o.command);
  const run = `${command} ${o.args.map(shellQuote).join(" ")}`.trim();
  return [
    SUPPORTED,
    ...(o.withheld ?? []).map((name) => `unset ${name} || exit ${EXIT.refused}`),
    // The environment, from stdin, with builtins only; any other name or a bad line ends it.
    `orrery_env() {`,
    `  while IFS= read -r orrery_l; do`,
    `    [ "$orrery_l" = ${CLAUDE_SDK_REMOTE_ENV_END} ] && return 0`,
    `    orrery_n=\${orrery_l%% *}`,
    `    case $orrery_n in ${accepted}) ;; *) return 1 ;; esac`,
    `    orrery_v=$(printf '%s' "\${orrery_l#* }" | base64 -d && printf x) || return 1`,
    `    export "$orrery_n=\${orrery_v%x}" || return 1`,
    `  done`,
    `  return 1`,
    `}`,
    `orrery_env || exit ${EXIT.refused}`,
    `unset -f orrery_env; unset orrery_l orrery_n orrery_v`,
    `cd ${shellQuote(o.cwd)} || exit ${EXIT.refused}`,
    `command -v ${command} >/dev/null 2>&1 || exit ${EXIT.missing}`,
    `orrery_d=${STATE_DIR}`,
    `(umask 077 && mkdir -p "$orrery_d") || exit ${EXIT.refused}`,
    ...TIDY,
    ...supervisorFunctions(o.token),
    `orrery_hb="$orrery_d/${o.token}.beat"`,
    `orrery_eof="$orrery_d/${o.token}.eof"`,
    // The relay: Orrery's lines to claude, its heartbeat dropped, each line read (heartbeat or
    // not) recorded as a beat (elapsed time). It decides nothing and is never signalled: it ends
    // when the input ends (recorded for the watchdog), when claude stops taking input, or once
    // the launch is done or stopped.
    `orrery_relay() {`,
    `  orrery_buf=`,
    `  while :; do`,
    `    IFS= read -r -t 1 orrery_line`,
    `    orrery_r=$?`,
    `    if [ "$orrery_r" -eq 0 ]; then`,
    `      orrery_up; printf '%s\\n' "$orrery_u" > "$orrery_hb"`,
    `      orrery_line=$orrery_buf$orrery_line`,
    `      orrery_buf=`,
    `      [ "$orrery_line" = ${CLAUDE_SDK_REMOTE_PING} ] && continue`,
    `      if [ "$orrery_line" = ${CLAUDE_SDK_REMOTE_LEAVE} ]; then : > "$orrery_kp"; continue; fi`,
    `      printf '%s\\n' "$orrery_line" || return 1`,
    `    elif [ "$orrery_r" -gt 128 ]; then`,
    `      if [ -n "$orrery_line" ]; then orrery_buf=$orrery_buf$orrery_line; orrery_up; printf '%s\\n' "$orrery_u" > "$orrery_hb"; fi`,
    `      orrery_state`,
    `      case $orrery_st in done|stopped) return 1 ;; esac`,
    `    else`,
    `      orrery_line=$orrery_buf$orrery_line`,
    `      [ -n "$orrery_line" ] && printf '%s' "$orrery_line"`,
    `      orrery_up; printf '%s\\n' "$orrery_u" > "$orrery_eof"`,
    `      return 0`,
    `    fi`,
    `  done`,
    `}`,
    // Admission, under the lock.
    `exec 9>>"$orrery_lk" || exit ${EXIT.refused}`,
    `flock -w ${LOCK_WAIT_S} 9 || exit ${EXIT.refused}`,
    `orrery_state || exit ${EXIT.refused}`,
    `case $orrery_st in stopped|stopping) exit ${EXIT.stopped} ;; '') ;; *) exit ${EXIT.refused} ;; esac`,
    `orrery_up; printf '%s\\n' "$orrery_u" > "$orrery_hb" || exit ${EXIT.refused}`,
    `orrery_set starting || exit ${EXIT.refused}`,
    `trap : HUP INT TERM`,
    // The watchdog, apart from the relay so a relay blocked on a claude that stopped reading
    // cannot hold it: no beat for the timeout, or the grace over after the input ended, and the
    // launch is stopped under the lock (its own descriptor, so the lock is really taken). It only
    // ever signals through orrery_reap and orrery_leave.
    `(`,
    `  exec </dev/null >/dev/null 2>&1 8>>"$orrery_lk"`,
    `  while :; do`,
    `    orrery_state`,
    `    case $orrery_st in done|stopped) exit 0 ;; esac`,
    `    orrery_up; orrery_w=`,
    `    if [ -f "$orrery_eof" ]; then`,
    `      read -r orrery_w < "$orrery_eof"; orrery_lim=${beat.graceS * 100}`,
    `    else`,
    `      read -r orrery_w < "$orrery_hb"; orrery_lim=${beat.timeoutS * 100}`,
    `    fi`,
    // A stop not confirmed yet (or a record that cannot be read) is tried again every second; a
    // beat file read while it is
    // rewritten reads empty, and that round is skipped.
    `    case $orrery_st in stopping|invalid) orrery_w=0 ;; esac`,
    `    case $orrery_w in ''|*[!0-9]*) sleep 1; continue ;; esac`,
    `    if [ $((orrery_u - orrery_w)) -ge "$orrery_lim" ] && flock -w ${LOCK_WAIT_S} 8; then`,
    `      if [ -e "$orrery_kp" ]; then orrery_leave; else orrery_stop; fi && exit 0`,
    `      flock -u 8`,
    `    fi`,
    `    sleep 1`,
    `  done`,
    `) 9>&- &`,
    `exec 3<&0 </dev/null`,
    // claude's input from the relay through a process substitution, so wait waits for claude
    // alone; fd 3 closed for claude only after the relay, expanded first, took it. Neither
    // keeps the lock's descriptor.
    // The process that becomes claude waits until the state names it (pid and start time),
    // so nothing starts claude before the stop could know which process to watch; anything
    // else (a stop, or no admission within the bound) ends it before claude starts.
    `(`,
    `  orrery_i=0`,
    `  until orrery_state && [ "$orrery_st" = admitted ] && [ "$orrery_sp" = "$BASHPID" ]; do`,
    `    case $orrery_st in starting|''|invalid) ;; *) exit ${EXIT.stopped} ;; esac`,
    `    orrery_i=$((orrery_i + 1))`,
    `    [ "$orrery_i" -gt ${ADMIT_TRIES} ] && exit ${EXIT.refused}`,
    `    sleep 0.1`,
    `  done`,
    `  export "$orrery_k"`,
    `  exec ${run}`,
    `) < <(exec 2>/dev/null 9>&-; orrery_relay <&3) 3<&- 9>&- &`,
    `orrery_p=$!`,
    `exec 3<&-`,
    `orrery_ident "$orrery_p" || orrery_id=0`,
    `orrery_ps=$orrery_id`,
    // Not admitted: the state stays `starting`, and the process, never let start claude, is killed.
    `if ! orrery_set "admitted $orrery_p $orrery_ps"; then kill -9 "$orrery_p" 2>/dev/null; wait "$orrery_p"; exit ${EXIT.refused}; fi`,
    `orrery_i=0`,
    `until orrery_mine "$orrery_p" || ! orrery_is "$orrery_p" "$orrery_ps"; do`,
    `  orrery_i=$((orrery_i + 1))`,
    // Still not claude: it is the shell's own child, not yet waited for, so its pid is its own.
    `  if [ "$orrery_i" -gt ${ADMIT_TRIES} ]; then kill -9 "$orrery_p" 2>/dev/null; break; fi`,
    `  sleep 0.1`,
    `done`,
    // Not recorded as running: the state still names it as admitted, and it is ended here.
    `orrery_set "running $orrery_p $orrery_ps" || kill -9 "$orrery_p" 2>/dev/null`,
    `flock -u 9`,
    `trap - HUP INT TERM`,
    `wait "$orrery_p"`,
    `orrery_x=$?`,
    // The end, under the lock: what claude left is stopped and checked gone, then done. After a
    // normal close it is left, and a launch that Orrery's own close took to done is over already.
    `flock -w ${LOCK_WAIT_S} 9 || exit "$orrery_x"`,
    `orrery_was=`,
    `if orrery_state && [ "$orrery_st" = running ]; then`,
    `  orrery_was=running`,
    `  if [ -e "$orrery_kp" ]; then orrery_set done`,
    `  else orrery_reap && orrery_set done || orrery_set "stopping $orrery_sp $orrery_ss"; fi`,
    `elif [ "$orrery_st" != done ]; then`,
    `  orrery_stop`,
    `fi`,
    `flock -u 9`,
    `[ "$orrery_was" = running ] || exit ${EXIT.stopped}`,
    `exit "$orrery_x"`,
  ].join("\n");
}

/**
 * The remote shell script that stops the launch `token`, holding its lock (so never while a
 * launch is being admitted or ended), through `orrery_stop`: `stopped` only on evidence that
 * no marked process runs or can start, otherwise `stopping`, which the watchdog keeps
 * trying. Before admission (no state, or `starting` left by a remote shell that died there)
 * nothing may start `claude`, so `stopped` holds at once. Once a process was admitted, the stop
 * waits until that process (pid and start time) is gone or carries the marker, then kills
 * every marked process and checks them gone. Exits 0 when `stopped` (or `done`) is confirmed, 4
 * when it is not (one outlived the kills, or the admitted process neither went nor took the
 * marker), 5 when the lock is not free in time, 126 on a host without bash, `/proc` or `flock`.
 * With `everything: false` it is a normal close, through `orrery_leave`: only `claude` ends.
 */
export function claudeSdkRemoteStopScript(token: string, o: { everything: boolean } = { everything: true }): string {
  checkToken(token);
  return [
    SUPPORTED,
    `orrery_d=${STATE_DIR}`,
    `(umask 077 && mkdir -p "$orrery_d") || exit ${EXIT.refused}`,
    ...supervisorFunctions(token),
    `exec 9>>"$orrery_lk" || exit ${EXIT.refused}`,
    `flock -w ${LOCK_WAIT_S} 9 || exit ${EXIT.busy}`,
    o.everything ? `orrery_stop` : `orrery_leave`,
  ].join("\n");
}

/** ssh's own argument list for `script` on `host`: its configuration, then the login shell. */
function sshArgs(host: SshHost, script: string): string[] {
  return [...host.baseArgs(), "--", ...host.remoteCommand(script)];
}

/** ssh itself runs with the daemon's environment (its agent socket, its config); nothing of it is forwarded. */
function sshEnv(): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) if (v !== undefined) env[k] = v;
  return env;
}

/**
 * What a stop found: `stopped` once no marked process of the launch runs on the host, or, when what
 * `claude` started is left, once `claude` itself does not.
 */
export interface ClaudeSdkRemoteStop {
  stopped: boolean;
  /** Why it could not be confirmed: the stop's own exit, timeout or cancellation. */
  reason?: string | undefined;
}

function stopReason(r: BoundedResult): string | undefined {
  if (r.timedOut) return "the stop did not answer in time";
  if (r.spawnError) return `ssh could not be started (${r.spawnError})`;
  if (r.signal) return `the stop ended on ${r.signal}`;
  if (r.code === 0) return undefined;
  if (r.code === EXIT.survived) return "a process of the launch outlived the kills";
  if (r.code === EXIT.busy) return "the launch's lock was not free in time";
  if (r.code === EXIT.state) return "the launch's state on the host could not be read or written";
  if (r.code === EXIT.unsupported) return "the host lacks bash, /proc or flock";
  if (r.code === 255) return "ssh could not reach the host";
  return `the stop exited with ${r.code}`;
}

/** Stop the launch `token` on `host` over a connection of its own, bounded. */
async function stopRemote(host: SshHost, token: string, everything = true): Promise<ClaudeSdkRemoteStop> {
  const r = await runBounded(host.spec.sshBinary, sshArgs(host, claudeSdkRemoteStopScript(token, { everything })), {
    cwd: process.cwd(),
    env: sshEnv(),
    timeoutMs: host.spec.connectTimeoutMs + STOP_MARGIN_MS,
  });
  const reason = stopReason(r);
  return reason ? { stopped: false, reason } : { stopped: true };
}

/** The error a session or preflight reports when it cannot confirm the host stopped its launch. */
export function claudeSdkRemoteCleanupUnconfirmed(agentId: string, hostId: string, reason: string): OrreryError {
  return new OrreryError(
    "AGENT_TRANSPORT",
    `agent ${agentId}: Orrery could not confirm that Claude Code stopped on host ${hostId} (${reason}); ` +
      `the host stops it by itself once Orrery's heartbeat stops arriving`,
    { agentId, host: hostId, reason: "remote-cleanup-unconfirmed", detail: reason },
  );
}

/**
 * `claudeSdkPreflight` for `claude` on an SSH host: its version and whether it is signed in,
 * asked there over the host's SSH configuration, each probe bounded and, when it did not
 * finish, stopped there (a stop that cannot be confirmed fails the preflight). The executable
 * is the agent's `command` as the remote login shell finds it; the environment is the remote
 * one, written to stdin.
 */
export async function claudeSdkSshPreflight(options: ClaudeSdkSshPreflightOptions): Promise<ClaudeSdkPreflight> {
  const { host, agent, cwd } = options;
  const env = claudeSdkRemoteEnvironment(agent, options.orreryEnv, options.withheldEnv);
  const executable = agent.command.length > 0 ? agent.command : CLAUDE_SDK_DEFAULT_COMMAND;
  const timeoutMs = options.timeoutMs ?? CLAUDE_SDK_PREFLIGHT_TIMEOUT_MS;
  const run = async (args: string[]) => {
    const token = claudeSdkRemoteToken();
    const script = claudeSdkRemoteScript({
      agentId: agent.id,
      hostId: host.id,
      command: executable,
      args,
      cwd,
      names: Object.keys(env),
      withheld: options.withheldEnv,
      token,
    });
    const result = await runBounded(host.spec.sshBinary, sshArgs(host, script), {
      cwd: process.cwd(),
      env: sshEnv(),
      timeoutMs,
      signal: options.signal,
      input: claudeSdkRemoteEnvInput(env),
    });
    // A probe cut short may still run there; it is stopped before the preflight answers.
    if (result.timedOut || result.aborted || result.overLimit || result.signal !== null) {
      const stop = await stopRemote(host, token);
      if (!stop.stopped) throw claudeSdkRemoteCleanupUnconfirmed(agent.id, host.id, stop.reason ?? "unknown");
    }
    if (result.code === EXIT.unsupported)
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agent.id}: host ${host.id} is not one Orrery runs Claude Code on through the Claude Agent SDK; it needs Linux, bash as the remote shell, and flock.`,
        { agentId: agent.id, host: host.id },
      );
    return result;
  };
  const place = { where: `on host ${host.id}`, there: `on ${host.id}` };
  return { executable, env, ...(await probeClaude(agent.id, executable, run, place)) };
}

/**
 * How one session on a remote host starts and stops its `claude` (`ClaudeSdkSessionOptions.remote`).
 */
export interface ClaudeSdkRemoteLaunch {
  hostId: string;
  /** Start `claude`; the environment is written to its stdin before the SDK writes anything. */
  spawn: (o: { command: string; args: string[]; cwd: string; env: Record<string, string> }) => ChildProcess;
  /** Whether the end of the input is a normal close, which leaves what `claude` started running there. */
  leaveOnEnd: (leave: boolean) => void;
  /**
   * Stop `claude` on the host, with `everything` also what it started, and confirm it is gone. A confirmed
   * stop is kept, one of everything for both; a failed one is tried again.
   */
  stop: (o: { everything: boolean }) => Promise<ClaudeSdkRemoteStop>;
}

/**
 * `child.stdin` replaced by a writer that forwards the SDK's input and, while it is between
 * lines, adds Orrery's heartbeat, until the input ends or the process exits. When `leaves` says so at
 * the end, the line that makes it a normal close goes first.
 */
function withHeartbeat(child: ChildProcess, intervalMs: number, leaves: () => boolean): void {
  const real = child.stdin;
  if (!real) return;
  let atLineStart = true;
  let writing = 0;
  const timer = setInterval(() => {
    if (atLineStart && writing === 0 && !real.destroyed && !real.writableEnded)
      real.write(`${CLAUDE_SDK_REMOTE_PING}\n`);
  }, intervalMs);
  timer.unref();
  const stopBeat = () => clearInterval(timer);
  child.once("exit", stopBeat);
  real.once("close", stopBeat);
  real.on("error", () => undefined);
  const relay = new Writable({
    write(chunk: Buffer | string, encoding, callback) {
      const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
      if (text.length) atLineStart = text.endsWith("\n");
      writing++;
      real.write(chunk, encoding, (error) => {
        writing--;
        callback(error ?? null);
      });
    },
    final(callback) {
      stopBeat();
      // In the middle of a line it would be part of that line, and the host then stops everything.
      if (leaves() && atLineStart) real.write(`${CLAUDE_SDK_REMOTE_LEAVE}\n`);
      real.end(() => callback());
    },
    destroy(error, callback) {
      stopBeat();
      real.destroy(error ?? undefined);
      callback(error);
    },
  });
  relay.on("error", () => undefined);
  Object.defineProperty(child, "stdin", { value: relay, configurable: true });
}

/**
 * The launch of one session's `claude` on `host`: ssh, in its own process group so a kill
 * reaches it, stdin (with Orrery's heartbeat) and stdout piped for stream-json, stderr dropped;
 * the host owns the launch (see the module comment), and `stop` ends it there.
 */
export function claudeSdkSshLaunch(
  host: SshHost,
  agentId: string,
  withheld?: readonly string[],
  heartbeat: ClaudeSdkRemoteHeartbeat = CLAUDE_SDK_REMOTE_HEARTBEAT,
): ClaudeSdkRemoteLaunch {
  const token = claudeSdkRemoteToken();
  let leave = false;
  /** The stop of everything, and the one of `claude` alone: the one that runs, or that was confirmed. */
  const stops = new Map<boolean, Promise<ClaudeSdkRemoteStop>>();
  return {
    hostId: host.id,
    leaveOnEnd: (on) => void (leave = on),
    spawn: (o) => {
      const script = claudeSdkRemoteScript({
        agentId,
        hostId: host.id,
        command: o.command,
        args: o.args,
        cwd: o.cwd,
        names: Object.keys(o.env),
        withheld,
        token,
        heartbeat,
      });
      const child = spawn(host.spec.sshBinary, sshArgs(host, script), {
        env: sshEnv(),
        stdio: ["pipe", "pipe", "ignore"],
        detached: true,
        windowsHide: true,
      });
      // First on stdin, ahead of anything the SDK writes.
      child.stdin?.write(claudeSdkRemoteEnvInput(o.env));
      withHeartbeat(child, heartbeat.intervalMs, () => leave);
      return child;
    },
    stop: ({ everything }) => {
      const kept = stops.get(true) ?? stops.get(everything);
      if (kept) return kept;
      const stop = stopRemote(host, token, everything).then((r) => {
        if (!r.stopped) stops.delete(everything);
        return r;
      });
      stops.set(everything, stop);
      return stop;
    },
  };
}
