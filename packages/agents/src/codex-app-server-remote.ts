/**
 * The Codex app-server on an SSH host (#1166).
 *
 * Orrery's driver stays in the daemon; only `codex app-server` runs on the other machine, started
 * over the host's own SSH configuration (identity file, port, login shell) the way the ACP route
 * starts an agent there, with the app-server's JSON-RPC on the connection's stdin and stdout. It
 * runs as the person's own login on that machine, with the Codex, `CODEX_HOME` and sign-in found
 * there. Orrery reads no credentials there and offers no login: a signed-out Codex is refused with
 * `codex login` guidance, as on Orrery's own machine. The host must be Linux (the checks and the
 * ownership below read `/proc`) with bash as the remote shell, `flock` (util-linux) and
 * coreutils; anything else is refused before Codex starts.
 *
 * **The image is checked there, before and after the start.** Before anything starts, the remote
 * shell finds the agent's `command` on its own `PATH`, resolves it to the file itself, and reports
 * that file's SHA-256 and inode (read through one descriptor whose file is unchanged across the
 * read), the digest of each package file Orrery pins (#1286; each reached through no link), whether
 * every `bwrap` on Codex's `PATH` is root's alone (`namei`), and the machine (`uname`). Orrery
 * compares the report with the pins for that machine (`CODEX_VERIFIED_IMAGES`,
 * `CODEX_VERIFIED_PACKAGE_FILES`) and answers go or no: on no, nothing starts. On go, the shell
 * starts exactly the file it checked (its resolved path), and once the started process runs it
 * (it carries the launch marker, which it gets only by that `exec`), the shell reads
 * `/proc/<pid>/exe` and requires the same inode and digest; otherwise it kills the process before
 * Orrery sends it anything and exits 123. Only then does it say `bound`, and only then does Orrery
 * speak to Codex. These are the host's own reports: they bind what runs to what was checked on
 * that machine, they do not defend against the remote account itself.
 *
 * **No value in an argument list.** The remote command line holds names, the directory, the
 * command and its arguments, never an environment value: Orrery writes each value to the
 * connection's stdin first (`NAME base64`, then an end line), and the remote shell reads and
 * exports them with builtins before Codex starts. Secret references are not carried to an SSH
 * host on this route: an agent with one is refused (`openCodexAppServerSession`).
 *
 * **Ownership is a marker, not a number.** Every process of a launch carries
 * `ORRERY_CODEX_APP_SERVER_LAUNCH=<token>` in its environment, the token unique to that launch. A
 * stop (by the host or by Orrery) signals a process only after reading that marker in its
 * `/proc/<pid>/environ`, immediately before the signal, so a reused pid, or another launch's
 * process, is never signalled. A process that clears its own environment is not followed.
 *
 * **One supervisor, explicit states**, as for Claude Code on an SSH host (#1130): each launch
 * has a state file on the host (`starting`, `admitted`, `running`, `stopping`, `stopped`, `done`)
 * written only while holding the launch's lock (`flock`), so a stop never runs while a launch is
 * started but not yet visible, and a launch a stop overtook never starts. `stopped` and `done` are
 * written only on evidence that no marked process runs or can start.
 *
 * **The host stops it by itself.** Codex's stdin comes through a relay in the remote shell, which
 * forwards Orrery's lines, drops Orrery's heartbeat (`CODEX_SSH_PING`) and records a beat for every
 * line. A watchdog stops the launch when no beat comes for `heartbeat.timeoutS`, or
 * `heartbeat.graceS` after the input ended, with elapsed time (`/proc/uptime`), not the wall clock.
 *
 * **Orrery confirms it.** Whenever the connection ends, and on every cleanup, Orrery runs the stop over
 * a new SSH connection and checks that no marked process of the launch runs. The handle's `exited`
 * settles only once that is confirmed, so a session counts the app-server gone only on that
 * evidence; a stop that cannot be confirmed fails the cleanup (`remote-cleanup-unconfirmed`), and
 * the host's own heartbeat stop is what remains.
 */
import { spawn } from "node:child_process";
import { readFileSync, readlinkSync } from "node:fs";
import { randomBytes } from "node:crypto";
import { posix } from "node:path";
import { Writable, type Readable } from "node:stream";
import { OrreryError } from "@orrery/core";
import { CODEX_VERIFIED_IMAGES, CODEX_VERIFIED_PACKAGE_FILES } from "./codex-image.js";
import { killIfRunning, shellQuote, StderrTail, type AgentProcessHandle, type ProcessExit } from "./host.js";
import type { SshHost } from "./hosts/ssh-host.js";

const VARIABLE = /^[A-Za-z_][A-Za-z0-9_]*$/;
const TOKEN = /^[0-9a-f]{32}$/;
const SHA256 = /^[0-9a-f]{64}$/;
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/;
/** The prefix of every line the remote shell reports before Codex speaks. */
export const CODEX_SSH_REPORT = "Orrery-CODEX-SSH";
/** The line that ends the environment Orrery writes to stdin before anything else. */
export const CODEX_SSH_ENV_END = "Orrery-CODEX-SSH-ENV-END";
/** Orrery's answer to the report: start the Codex that was checked. */
export const CODEX_SSH_GO = "Orrery-CODEX-SSH-GO";
/** Orrery's heartbeat line on Codex's input, which the remote relay drops. */
export const CODEX_SSH_PING = "Orrery-CODEX-SSH-PING";
/** The environment marker every process of a launch carries. */
export const CODEX_SSH_LAUNCH_VARIABLE = "ORRERY_CODEX_APP_SERVER_LAUNCH";
/** Where the remote shell keeps each launch's state files, under the remote `$HOME`. */
const STATE_DIR = '"$HOME/.cache/orrery/codex-app-server"';
/** How long the stop's own SSH connection may take beyond the host's connect timeout. */
const STOP_MARGIN_MS = 30_000;
/** How long the report and the binding may take beyond the host's connect timeout (hashing Codex there). */
const START_MARGIN_MS = 60_000;
/** How long a script waits for a launch's lock, in seconds. */
const LOCK_WAIT_S = 20;
/** How many tenths of a second admission waits for the started process to carry the marker. */
const ADMIT_TRIES = 100;
/** Exit codes the remote scripts use before Codex runs. */
const EXIT = {
  refused: 125,
  unsupported: 126,
  missing: 127,
  stopped: 137,
  unbound: 123,
  cwd: 122,
  survived: 4,
  busy: 5,
  state: 6,
} as const;

/** The host-side stop when Orrery goes silent: a heartbeat this often, given up after `timeoutS`. */
export interface CodexSshHeartbeat {
  intervalMs: number;
  timeoutS: number;
  /** After the input ends, how long Codex has to exit before the host stops it. */
  graceS: number;
}
export const CODEX_SSH_HEARTBEAT: CodexSshHeartbeat = { intervalMs: 5_000, timeoutS: 30, graceS: 10 };

/** The pins a launch is checked against: Orrery's own, or a test's. */
export interface CodexSshPins {
  images: Readonly<Record<string, Readonly<Record<string, string>>>>;
  packageFiles: Readonly<Record<string, Readonly<Record<string, Readonly<Record<string, string>>>>>>;
}
export const CODEX_SSH_PINS: CodexSshPins = {
  images: CODEX_VERIFIED_IMAGES,
  packageFiles: CODEX_VERIFIED_PACKAGE_FILES,
};

/** Every package file any pin names, in a fixed order: what the remote shell reports on. */
export function codexSshPackagePaths(pins: CodexSshPins = CODEX_SSH_PINS): string[] {
  const paths = new Set<string>();
  for (const targets of Object.values(pins.packageFiles))
    for (const files of Object.values(targets)) for (const p of Object.keys(files)) paths.add(p);
  for (const p of paths)
    if (p.split("/").some((part) => part === "" || part === "." || part === ".."))
      throw new OrreryError("INTERNAL", `a pinned Codex package path must be plain: ${p}`);
  return [...paths].sort();
}

/** `uname -s` and `uname -m` as a key of the pins (`linux-x64`), or undefined. */
export function codexSshTarget(os: string, machine: string): string | undefined {
  if (os !== "Linux") return undefined;
  const arch = ({ x86_64: "x64", amd64: "x64", aarch64: "arm64", arm64: "arm64" } as Record<string, string>)[machine];
  return arch ? `linux-${arch}` : undefined;
}

function checkNames(agentId: string, hostId: string, names: readonly string[]): void {
  for (const name of names)
    if (!VARIABLE.test(name) || name === CODEX_SSH_LAUNCH_VARIABLE)
      throw new OrreryError(
        "CONFIG_INVALID",
        `agent ${agentId}: environment variable name '${name}' cannot be set on host '${hostId}'`,
        { agentId, hostId },
      );
}

/**
 * What Orrery writes to stdin before anything else: one `NAME base64(value)` line per variable,
 * then the end line. The remote shell reads exactly this much.
 */
export function codexSshEnvInput(env: Readonly<Record<string, string>>): string {
  const lines = Object.entries(env).map(([k, v]) => `${k} ${Buffer.from(v, "utf8").toString("base64")}\n`);
  return `${lines.join("")}${CODEX_SSH_ENV_END}\n`;
}

/** A fresh launch token: names this launch's marker and state files on the host. */
export function codexSshToken(): string {
  return randomBytes(16).toString("hex");
}

function checkToken(token: string): void {
  if (!TOKEN.test(token)) throw new OrreryError("INTERNAL", "a remote launch token must be 32 lowercase hex digits");
}

/**
 * The supervisor's shell functions, shared by the launch, the watchdog and the stop (see the
 * module comment; the same states and transitions as #1130's).
 */
function supervisorFunctions(token: string): string[] {
  return [
    `orrery_k=${CODEX_SSH_LAUNCH_VARIABLE}=${token}`,
    `orrery_sf="$orrery_d/${token}.state"`,
    `orrery_lk="$orrery_d/${token}.lock"`,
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
    `  if ! orrery_state; then orrery_reap; return ${EXIT.state}; fi`,
    `  case $orrery_st in`,
    `    ''|starting) if ! orrery_set stopped; then orrery_reap; return ${EXIT.state}; fi`,
    `      orrery_reap && return 0`,
    `      orrery_set stopping; return ${EXIT.survived} ;;`,
    `    done|stopped) orrery_reap && return 0`,
    `      orrery_set stopping; return ${EXIT.survived} ;;`,
    `  esac`,
    `  orrery_c="$orrery_sp $orrery_ss"`,
    `  if ! orrery_set "stopping $orrery_c"; then orrery_settle $orrery_c; orrery_reap; return ${EXIT.state}; fi`,
    `  orrery_settle $orrery_c && orrery_reap || return ${EXIT.survived}`,
    `  orrery_set stopped || return ${EXIT.state}`,
    `  return 0`,
    `}`,
  ];
}

/** A launch's files are removed once it ended more than a day ago (housekeeping only). */
const TIDY = [
  `for orrery_f in "$orrery_d"/*.state; do`,
  `  [ -f "$orrery_f" ] || continue`,
  `  orrery_g=; read -r orrery_g _ < "$orrery_f"`,
  `  case $orrery_g in done|stopped) ;; *) continue ;; esac`,
  `  [ -n "$(find "$orrery_f" -mmin +1440 2>/dev/null)" ] && rm -f "\${orrery_f%.state}".*`,
  `done`,
];

/** What every script needs on the host: bash, `/proc`, `flock` and the coreutils the checks use. */
const SUPPORTED =
  `[ -n "\${BASH_VERSION:-}" ] && [ -r /proc/self/environ ] && command -v flock >/dev/null 2>&1 && ` +
  `command -v sha256sum >/dev/null 2>&1 && command -v stat >/dev/null 2>&1 && command -v readlink >/dev/null 2>&1 ` +
  `&& command -v base64 >/dev/null 2>&1 || exit ${EXIT.unsupported}`;

/**
 * The checks the remote shell reports on before anything starts (see the module comment). Each
 * line is `Orrery-CODEX-SSH <what> …`; paths and other text are base64.
 */
function checkFunctions(packagePaths: readonly string[]): string[] {
  const R = CODEX_SSH_REPORT;
  return [
    `orrery_b64() { printf '%s' "$1" | base64 -w0; }`,
    // The digest and inode of a file, read through one descriptor whose file is unchanged
    // (inode, size, modification and change times) across the read: orrery_h, orrery_dev, orrery_ino.
    `orrery_hash() {`,
    `  orrery_h=; orrery_dev=; orrery_ino=`,
    `  exec 4<"$1" || return 1`,
    `  orrery_i1=$(stat -L -c '%d %i %s %Y %Z' /proc/self/fd/4 2>/dev/null) || { exec 4<&-; return 1; }`,
    `  orrery_h=$(sha256sum <&4 2>/dev/null) || { exec 4<&-; return 1; }`,
    `  orrery_i2=$(stat -L -c '%d %i %s %Y %Z' /proc/self/fd/4 2>/dev/null)`,
    `  exec 4<&-`,
    `  [ -n "$orrery_i1" ] && [ "$orrery_i1" = "$orrery_i2" ] || return 1`,
    `  orrery_h=\${orrery_h%% *}`,
    `  case $orrery_h in ''|*[!0-9a-f]*) return 1 ;; esac`,
    `  [ \${#orrery_h} -eq 64 ] || return 1`,
    `  orrery_dev=\${orrery_i1%% *}; orrery_ino=\${orrery_i1#* }; orrery_ino=\${orrery_ino%% *}`,
    `}`,
    `orrery_report() {`,
    `  printf '${R} target %s %s\\n' "$(uname -s)" "$(uname -m)"`,
    `  if orrery_hash "$orrery_exe" 2>/dev/null; then`,
    `    orrery_xh=$orrery_h; orrery_xb="$orrery_dev $orrery_ino"`,
    `    printf '${R} entry %s %s %s\\n' "$(orrery_b64 "$orrery_exe")" "$orrery_h" "$orrery_xb"`,
    `  else`,
    `    printf '${R} entry unreadable\\n'`,
    `  fi`,
    `  orrery_root=\${orrery_exe%/*}; orrery_root=\${orrery_root%/*}`,
    `  orrery_n=0`,
    `  for orrery_p in ${packagePaths.map(shellQuote).join(" ")}; do`,
    `    orrery_w=$orrery_root; orrery_r=ok; orrery_rest=$orrery_p`,
    `    while [ -n "$orrery_rest" ]; do`,
    `      orrery_w=$orrery_w/\${orrery_rest%%/*}`,
    `      case $orrery_rest in */*) orrery_rest=\${orrery_rest#*/}; orrery_last= ;; *) orrery_rest=; orrery_last=1 ;; esac`,
    `      if [ -L "$orrery_w" ]; then orrery_r=notplain; break; fi`,
    `      if [ -n "$orrery_last" ]; then [ -f "$orrery_w" ] || { orrery_r=notplain; break; }`,
    `      else [ -d "$orrery_w" ] || { orrery_r=notplain; break; }; fi`,
    `    done`,
    `    if [ "$orrery_r" = ok ] && orrery_hash "$orrery_w" 2>/dev/null; then`,
    `      printf '${R} file %s ok %s\\n' "$orrery_n" "$orrery_h"`,
    `    elif [ "$orrery_r" = ok ]; then printf '${R} file %s unreadable\\n' "$orrery_n"`,
    `    else printf '${R} file %s notplain\\n' "$orrery_n"; fi`,
    `    orrery_n=$((orrery_n + 1))`,
    `  done`,
    // Each bwrap on Codex's PATH, exactly the path Codex would look up: every hop root's alone.
    `  orrery_bw="ok"`,
    `  if [ -n "\${PATH+x}" ]; then`,
    `    orrery_rest=$PATH:`,
    `    while [ -n "$orrery_rest" ]; do`,
    `      orrery_e=\${orrery_rest%%:*}; orrery_rest=\${orrery_rest#*:}`,
    `      case $orrery_e in /*) ;; *) orrery_bw="entry $(orrery_b64 "$orrery_e")"; break ;; esac`,
    `      case "$orrery_e/" in */./*|*/../*) orrery_bw="entry $(orrery_b64 "$orrery_e")"; break ;; esac`,
    `      orrery_c=$orrery_e`,
    `      while :; do case $orrery_c in */) orrery_c=\${orrery_c%/} ;; *) break ;; esac; done`,
    `      orrery_c=$orrery_c/bwrap`,
    `      [ -e "$orrery_c" ] || [ -L "$orrery_c" ] || continue`,
    `      if ! command -v namei >/dev/null 2>&1 || ! orrery_nm=$(namei -mo -- "$orrery_c" 2>/dev/null); then`,
    `        orrery_bw="unchecked $(orrery_b64 "$orrery_c")"; break`,
    `      fi`,
    `      orrery_bad=`,
    `      while IFS= read -r orrery_ln; do`,
    `        case $orrery_ln in "f: "*) continue ;; esac`,
    `        set -f; set -- $orrery_ln; set +f`,
    `        case $1 in [-dlcbps][-r][-w][-xsS][-r][-w][-xsS][-r][-w][-xtT]) ;; *) orrery_bad=1; break ;; esac`,
    `        [ "$2" = root ] || { orrery_bad=1; break; }`,
    `        case $1 in l*) ;; ?????w*|????????w*) orrery_bad=1; break ;; esac`,
    `      done <<< "$orrery_nm"`,
    `      if [ -n "$orrery_bad" ]; then orrery_bw="unsafe $(orrery_b64 "$orrery_c")"; break; fi`,
    `    done`,
    `  fi`,
    `  printf '${R} bwrap %s\\n' "$orrery_bw"`,
    `  if [ -n "\${TMPDIR+x}" ]; then printf '${R} tmpdir %s\\n' "$(orrery_b64 "$TMPDIR")"; else printf '${R} tmpdir -\\n'; fi`,
    // Which kernel and mount namespace the host runs in: whether its paths are Orrery's own.
    `  printf '${R} host %s %s\\n' "$(cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo -)" "$(orrery_b64 "$(readlink /proc/self/ns/mnt 2>/dev/null)")"`,
    `  printf '${R} cwd %s\\n' "$(orrery_b64 "$(pwd -P)")"`,
    `  printf '${R} end\\n'`,
    `}`,
  ];
}

/**
 * The remote shell script that checks and starts `command` in `cwd` (see the module comment):
 * `withheld` unset, the variables `names` read from stdin and exported, the report, Orrery's go,
 * then the launch as a supervisor with explicit states, the started process bound to the checked
 * file before Orrery is told `bound`. Exits 127 when `command` is not found there, 126 on a host
 * without bash, `/proc`, `flock` or coreutils, 125 on input it refuses (or no go), 122 when `cwd`
 * is not there, 123 when the started process does not run the checked file, 137 when a stop came
 * first. Names are checked, the rest quoted; no value is in it.
 */
export function codexSshRemoteScript(o: {
  agentId: string;
  hostId: string;
  command: string;
  args: readonly string[];
  cwd: string;
  names: readonly string[];
  withheld?: readonly string[] | undefined;
  token: string;
  heartbeat?: CodexSshHeartbeat | undefined;
  packagePaths: readonly string[];
}): string {
  checkNames(o.agentId, o.hostId, [...o.names, ...(o.withheld ?? [])]);
  checkToken(o.token);
  const beat = o.heartbeat ?? CODEX_SSH_HEARTBEAT;
  if (!Number.isInteger(beat.timeoutS) || beat.timeoutS < 1 || !Number.isInteger(beat.graceS) || beat.graceS < 0)
    throw new OrreryError("INTERNAL", "a remote heartbeat timeout and grace are whole seconds");
  const accepted = o.names.length ? o.names.join("|") : "''";
  const run = `"$orrery_exe" ${o.args.map(shellQuote).join(" ")}`.trim();
  return [
    SUPPORTED,
    ...(o.withheld ?? []).map((name) => `unset ${name} || exit ${EXIT.refused}`),
    `orrery_env() {`,
    `  while IFS= read -r orrery_l; do`,
    `    [ "$orrery_l" = ${CODEX_SSH_ENV_END} ] && return 0`,
    `    orrery_n=\${orrery_l%% *}`,
    `    case $orrery_n in ${accepted}) ;; *) return 1 ;; esac`,
    `    orrery_v=$(printf '%s' "\${orrery_l#* }" | base64 -d && printf x) || return 1`,
    `    export "$orrery_n=\${orrery_v%x}" || return 1`,
    `  done`,
    `  return 1`,
    `}`,
    `orrery_env || exit ${EXIT.refused}`,
    `unset -f orrery_env; unset orrery_l orrery_n orrery_v`,
    `cd ${shellQuote(o.cwd)} 2>/dev/null || exit ${EXIT.cwd}`,
    // The file itself, found as the remote login shell finds the command: what is checked, and
    // what is started.
    `orrery_cmd=$(command -v -- ${shellQuote(o.command)} 2>/dev/null) || exit ${EXIT.missing}`,
    `case $orrery_cmd in /*) ;; *) exit ${EXIT.missing} ;; esac`,
    `orrery_exe=$(readlink -f -- "$orrery_cmd" 2>/dev/null) || exit ${EXIT.missing}`,
    `[ -f "$orrery_exe" ] || exit ${EXIT.missing}`,
    ...checkFunctions(o.packagePaths),
    `orrery_report`,
    `IFS= read -r orrery_go || exit ${EXIT.refused}`,
    `[ "$orrery_go" = ${CODEX_SSH_GO} ] || exit ${EXIT.refused}`,
    `[ -n "\${orrery_xh:-}" ] || exit ${EXIT.refused}`,
    `orrery_d=${STATE_DIR}`,
    `(umask 077 && mkdir -p "$orrery_d") || exit ${EXIT.refused}`,
    ...TIDY,
    ...supervisorFunctions(o.token),
    `orrery_hb="$orrery_d/${o.token}.beat"`,
    `orrery_eof="$orrery_d/${o.token}.eof"`,
    `orrery_relay() {`,
    `  orrery_buf=`,
    `  while :; do`,
    `    IFS= read -r -t 1 orrery_line`,
    `    orrery_r=$?`,
    `    if [ "$orrery_r" -eq 0 ]; then`,
    `      orrery_up; printf '%s\\n' "$orrery_u" > "$orrery_hb"`,
    `      orrery_line=$orrery_buf$orrery_line`,
    `      orrery_buf=`,
    `      [ "$orrery_line" = ${CODEX_SSH_PING} ] && continue`,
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
    // The watchdog.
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
    `    case $orrery_st in stopping|invalid) orrery_w=0 ;; esac`,
    `    case $orrery_w in ''|*[!0-9]*) sleep 1; continue ;; esac`,
    `    if [ $((orrery_u - orrery_w)) -ge "$orrery_lim" ] && flock -w ${LOCK_WAIT_S} 8; then`,
    `      orrery_stop && exit 0`,
    `      flock -u 8`,
    `    fi`,
    `    sleep 1`,
    `  done`,
    `) 9>&- &`,
    `exec 3<&0 </dev/null`,
    // The process that becomes Codex waits until the state names it, then runs the checked file.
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
    `if ! orrery_set "admitted $orrery_p $orrery_ps"; then kill -9 "$orrery_p" 2>/dev/null; wait "$orrery_p"; exit ${EXIT.refused}; fi`,
    `orrery_i=0`,
    `until orrery_mine "$orrery_p" || ! orrery_is "$orrery_p" "$orrery_ps"; do`,
    `  orrery_i=$((orrery_i + 1))`,
    `  if [ "$orrery_i" -gt ${ADMIT_TRIES} ]; then kill -9 "$orrery_p" 2>/dev/null; break; fi`,
    `  sleep 0.1`,
    `done`,
    // The binding: the started process runs the very file checked (same inode, same digest),
    // read from the kernel's view of it; otherwise it is killed before Orrery sends it anything.
    `orrery_unbound=1`,
    `if orrery_mine "$orrery_p" && orrery_hash "/proc/$orrery_p/exe" 2>/dev/null && [ "$orrery_h" = "$orrery_xh" ] && [ "$orrery_dev $orrery_ino" = "$orrery_xb" ]; then`,
    `  orrery_unbound=`,
    `else`,
    `  kill -9 "$orrery_p" 2>/dev/null`,
    `fi`,
    `orrery_set "running $orrery_p $orrery_ps" || { kill -9 "$orrery_p" 2>/dev/null; orrery_unbound=1; }`,
    `flock -u 9`,
    `trap - HUP INT TERM`,
    `[ -z "$orrery_unbound" ] && printf '${CODEX_SSH_REPORT} bound\\n'`,
    `wait "$orrery_p"`,
    `orrery_x=$?`,
    `flock -w ${LOCK_WAIT_S} 9 || exit "$orrery_x"`,
    `orrery_was=`,
    `if orrery_state && [ "$orrery_st" = running ]; then`,
    `  orrery_was=running`,
    `  orrery_reap && orrery_set done || orrery_set "stopping $orrery_sp $orrery_ss"`,
    `else`,
    `  orrery_stop`,
    `fi`,
    `flock -u 9`,
    `[ -n "$orrery_unbound" ] && exit ${EXIT.unbound}`,
    `[ "$orrery_was" = running ] || exit ${EXIT.stopped}`,
    `exit "$orrery_x"`,
  ].join("\n");
}

/**
 * The remote shell script that stops the launch `token`, holding its lock: exits 0 when
 * `stopped` (or `done`) is confirmed, 4 when it is not, 5 when the lock is not free in time,
 * 6 when the state cannot be read or written, 126 on a host without what the scripts need.
 */
export function codexSshStopScript(token: string): string {
  checkToken(token);
  return [
    SUPPORTED,
    `orrery_d=${STATE_DIR}`,
    `(umask 077 && mkdir -p "$orrery_d") || exit ${EXIT.refused}`,
    ...supervisorFunctions(token),
    `exec 9>>"$orrery_lk" || exit ${EXIT.refused}`,
    `flock -w ${LOCK_WAIT_S} 9 || exit ${EXIT.busy}`,
    `orrery_stop`,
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

/** What a stop found: `stopped` once no marked process of the launch runs on the host. */
export interface CodexSshStop {
  stopped: boolean;
  reason?: string | undefined;
}

function stopReason(code: number | null, signal: NodeJS.Signals | null, timedOut: boolean, spawnError?: string) {
  if (timedOut) return "the stop did not answer in time";
  if (spawnError) return `ssh could not be started (${spawnError})`;
  if (signal) return `the stop ended on ${signal}`;
  if (code === 0) return undefined;
  if (code === EXIT.survived) return "a process of the launch outlived the kills";
  if (code === EXIT.busy) return "the launch's lock was not free in time";
  if (code === EXIT.state) return "the launch's state on the host could not be read or written";
  if (code === EXIT.unsupported) return "the host lacks bash, /proc, flock or coreutils";
  if (code === 255) return "ssh could not reach the host";
  return `the stop exited with ${code}`;
}

/** Stop the launch `token` on `host` over a connection of its own, bounded. */
export function codexSshStop(host: SshHost, token: string): Promise<CodexSshStop> {
  return new Promise((resolve) => {
    let child;
    try {
      child = spawn(host.spec.sshBinary, sshArgs(host, codexSshStopScript(token)), {
        env: sshEnv(),
        stdio: "ignore",
        windowsHide: true,
      });
    } catch (error) {
      resolve({ stopped: false, reason: stopReason(null, null, false, String(error)) });
      return;
    }
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      killIfRunning(child, "SIGKILL");
    }, host.spec.connectTimeoutMs + STOP_MARGIN_MS);
    child.once("error", (error) => {
      clearTimeout(timer);
      resolve({ stopped: false, reason: stopReason(null, null, false, error.message) });
    });
    child.once("exit", (code, signal) => {
      clearTimeout(timer);
      const reason = stopReason(code, signal, timedOut);
      resolve(reason ? { stopped: false, reason } : { stopped: true });
    });
  });
}

/** The error a session reports when it cannot confirm the host stopped its launch. */
export function codexSshCleanupUnconfirmed(agentId: string, hostId: string, reason: string): OrreryError {
  return new OrreryError(
    "AGENT_TRANSPORT",
    `agent ${agentId}: Orrery could not confirm that the Codex app-server stopped on host ${hostId} (${reason}); ` +
      `the host stops it by itself once Orrery's heartbeat stops arriving`,
    { agentId, host: hostId, reason: "remote-cleanup-unconfirmed", detail: reason },
  );
}

/** What the remote shell reported before anything started. */
export interface CodexSshReport {
  os?: string;
  machine?: string;
  entry?: { path: string; sha256: string; dev: string; ino: string } | "unreadable";
  files: Map<number, { sha256: string } | "unreadable" | "notplain">;
  bwrap?: { state: "ok" } | { state: "entry" | "unsafe" | "unchecked"; path: string };
  tmpdir?: string | null;
  cwd?: string;
  /** The host's kernel (`boot_id`) and mount namespace. */
  view?: CodexSshView;
}

/** A machine's view of its files: its kernel and its mount namespace. */
export interface CodexSshView {
  bootId: string;
  mntNs: string;
}

const decode = (b64: string | undefined): string | undefined => {
  if (b64 === undefined || !BASE64.test(b64)) return undefined;
  const text = Buffer.from(b64, "base64").toString("utf8");
  return Buffer.from(text, "utf8").toString("base64") === b64 ? text : undefined;
};

/**
 * One report line into `report`: `end` when the report is complete, `false` for a line that is
 * not one Orrery knows (the launch is then refused), `true` otherwise.
 */
export function codexSshReportLine(line: string, report: CodexSshReport): boolean | "end" {
  const [prefix, what, ...rest] = line.split(" ");
  if (prefix !== CODEX_SSH_REPORT || what === undefined) return false;
  switch (what) {
    case "target":
      if (rest.length !== 2 || report.os !== undefined) return false;
      [report.os, report.machine] = rest as [string, string];
      return true;
    case "entry": {
      if (report.entry !== undefined) return false;
      if (rest.length === 1 && rest[0] === "unreadable") {
        report.entry = "unreadable";
        return true;
      }
      const [b64, sha256, dev, ino] = rest;
      const path = decode(b64);
      if (rest.length !== 4 || !path || !SHA256.test(sha256!) || !/^\d+$/.test(dev!) || !/^\d+$/.test(ino!))
        return false;
      report.entry = { path, sha256: sha256!, dev: dev!, ino: ino! };
      return true;
    }
    case "file": {
      const [index, state, sha256] = rest;
      if (!/^\d+$/.test(index ?? "") || report.files.has(Number(index))) return false;
      if (state === "ok" && rest.length === 3 && SHA256.test(sha256!))
        report.files.set(Number(index), { sha256: sha256! });
      else if ((state === "unreadable" || state === "notplain") && rest.length === 2)
        report.files.set(Number(index), state);
      else return false;
      return true;
    }
    case "bwrap": {
      if (report.bwrap !== undefined) return false;
      const [state, b64] = rest;
      if (state === "ok" && rest.length === 1) report.bwrap = { state };
      else if ((state === "entry" || state === "unsafe" || state === "unchecked") && rest.length === 2) {
        const path = decode(b64);
        if (path === undefined) return false;
        report.bwrap = { state, path };
      } else return false;
      return true;
    }
    case "tmpdir": {
      if (report.tmpdir !== undefined || rest.length !== 1) return false;
      if (rest[0] === "-") report.tmpdir = null;
      else {
        const path = decode(rest[0]);
        if (path === undefined) return false;
        report.tmpdir = path;
      }
      return true;
    }
    case "cwd": {
      const path = decode(rest[0]);
      if (report.cwd !== undefined || rest.length !== 1 || !path?.startsWith("/")) return false;
      report.cwd = path;
      return true;
    }
    case "host": {
      const [bootId, b64] = rest;
      const mntNs = decode(b64);
      if (rest.length !== 2 || report.view !== undefined || !bootId || mntNs === undefined) return false;
      report.view = { bootId, mntNs };
      return true;
    }
    case "end":
      return rest.length === 0 ? "end" : false;
    default:
      return false;
  }
}

/** What Orrery accepted of a host's report: the verified version it starts. */
export interface CodexSshAccepted {
  version: string;
  target: string;
  /** The `$TMPDIR` Codex sees there, which a workspace-write sandbox lets it write unless excluded. */
  tmpdir?: string;
  /** The working directory there, links resolved. */
  cwd: string;
  /** The host's kernel and mount namespace. */
  view: CodexSshView;
}

/**
 * Orrery's verdict on a complete report: the verified Codex version it starts, or why not (as
 * `{ refusal, target }`, the reason in the words the local checks use).
 */
export function codexSshVerdict(
  hostId: string,
  report: CodexSshReport,
  pins: CodexSshPins,
  packagePaths: readonly string[],
): CodexSshAccepted | { refusal: string; target: string; details?: Record<string, unknown> } {
  const target = codexSshTarget(report.os ?? "", report.machine ?? "");
  const shown = target ?? `${report.os ?? "unknown"}-${report.machine ?? "unknown"}`;
  const refuse = (refusal: string, details?: Record<string, unknown>) => ({
    refusal,
    target: shown,
    ...(details ? { details } : {}),
  });
  if (!target || !Object.values(pins.images).some((images) => images[target] !== undefined))
    return refuse(`Orrery has no verified Codex build for host ${hostId} (${shown})`);
  if (
    report.entry === undefined ||
    report.cwd === undefined ||
    report.bwrap === undefined ||
    report.tmpdir === undefined ||
    report.view === undefined
  )
    return refuse(`host ${hostId} did not report every check Orrery asked for`);
  if (report.entry === "unreadable")
    return refuse(`Orrery could not check the Codex at its command on host ${hostId} before starting it`);
  const entry = report.entry;
  const version = Object.entries(pins.images).find(([, images]) => images[target] === entry.sha256)?.[0];
  if (version === undefined)
    return refuse(
      `the Codex at its command on host ${hostId} is not a build Orrery verified. Set the agent's command to the native codex binary of a verified version (an npm install's codex command is a Node script, which then starts that binary)`,
      { sha256: entry.sha256 },
    );
  const files = pins.packageFiles[version]?.[target];
  if (!files) return refuse(`Orrery has no pinned package files for Codex ${version} on ${target}`);
  if (posix.basename(posix.dirname(entry.path)) !== "bin")
    return refuse(`its command on host ${hostId} is not the bin/codex of a Codex package`, { check: "codex-package" });
  for (const [file, sha256] of Object.entries(files)) {
    const got = report.files.get(packagePaths.indexOf(file));
    if (got === undefined || got === "unreadable")
      return refuse(`the package's ${file} on host ${hostId} cannot be read`, { check: "codex-package" });
    if (got === "notplain")
      return refuse(`the package's ${file} on host ${hostId} is not a plain file reached through no link`, {
        check: "codex-package",
      });
    if (got.sha256 !== sha256)
      return refuse(`the package's ${file} on host ${hostId} is not the file Orrery verified for Codex ${version}`, {
        check: "codex-package",
      });
  }
  const bw = report.bwrap;
  if (bw.state === "entry")
    return refuse(
      `Codex's PATH on host ${hostId} has the entry ${JSON.stringify(bw.path)}, which Orrery cannot check as Codex would look it up (an empty, relative, "." or ".." entry). Give Codex a PATH of absolute directories`,
      { check: "codex-package" },
    );
  if (bw.state === "unsafe")
    return refuse(
      `Codex would run the bubblewrap at ${bw.path} on its PATH on host ${hostId} instead of its own, and a step of that path is not root's alone (owned by root and writable by no one else)`,
      { check: "codex-package" },
    );
  if (bw.state === "unchecked")
    return refuse(`Orrery could not check the bubblewrap at ${bw.path} on Codex's PATH on host ${hostId} (namei)`, {
      check: "codex-package",
    });
  return {
    version,
    target,
    cwd: report.cwd,
    ...(report.tmpdir ? { tmpdir: report.tmpdir } : {}),
    view: report.view,
  };
}

/** Why a launch ended before Codex started, from the remote shell's exit. */
function startExit(
  agentId: string,
  hostId: string,
  command: string,
  cwd: string,
  exit: ProcessExit,
  imageRefusal: CodexSshImageRefusal,
  target: string,
): OrreryError {
  const details = { agentId, host: hostId, exitCode: exit.code };
  switch (exit.code) {
    case EXIT.unsupported:
      return new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agentId}: host ${hostId} is not one Orrery runs the Codex app-server on; it needs Linux, bash as the remote shell, flock and coreutils.`,
        details,
      );
    case EXIT.missing:
      return new OrreryError(
        "AGENT_NOT_FOUND",
        `agent ${agentId} has driver: codex-app-server, but host ${hostId} has no Codex CLI at ${JSON.stringify(command)} on its login shell's PATH. ` +
          `Install Codex there (npm install -g @openai/codex) or set command to the path of its native codex executable.`,
        details,
      );
    case EXIT.cwd:
      return new OrreryError(
        "CONFIG_INVALID",
        `agent ${agentId}: the working directory ${cwd} does not exist on host ${hostId}, or cannot be entered there`,
        details,
      );
    case EXIT.unbound:
      return imageRefusal(
        target,
        `the process Orrery started on host ${hostId} does not run the Codex file the host checked before starting it`,
      );
    case EXIT.stopped:
      return new OrreryError(
        "AGENT_TRANSPORT",
        `agent ${agentId}: the launch on host ${hostId} was stopped before Codex started`,
        details,
      );
    case 255:
      return new OrreryError("AGENT_TRANSPORT", `agent ${agentId}: ssh could not reach host ${hostId}`, details);
    default:
      return new OrreryError(
        "AGENT_TRANSPORT",
        `agent ${agentId}: the connection to host ${hostId} ended (exit ${exit.code ?? exit.signal}) before Codex started`,
        details,
      );
  }
}

/** How the session words an image refusal (`codexImageRefusal`), so both routes say it alike. */
export type CodexSshImageRefusal = (target: string, why: string, details?: Record<string, unknown>) => OrreryError;

export interface CodexSshLaunchOptions {
  host: SshHost;
  agentId: string;
  /** The agent's `command`, as the remote login shell finds it. */
  command: string;
  /** Codex's arguments: the agent's own, the session flags, then `app-server`. */
  args: readonly string[];
  /** The working directory on that machine. */
  cwd: string;
  /** The environment set there on top of the remote login shell's: names and values. */
  env: Readonly<Record<string, string>>;
  /** Names unset there before Codex starts. */
  withheld?: readonly string[] | undefined;
  imageRefusal: CodexSshImageRefusal;
  heartbeat?: CodexSshHeartbeat | undefined;
  /** For tests: the pins the report is checked against. */
  pins?: CodexSshPins | undefined;
  /** For tests: how long the report and the binding may take. */
  startTimeoutMs?: number | undefined;
}

/** One launch of `codex app-server` on an SSH host. */
export interface CodexSshLaunch {
  /**
   * The process as the session sees it: stdio once `ready`, `exited` once the connection ended
   * and the host confirmed nothing of the launch runs, `kill` ends ssh here and asks the host to stop.
   */
  handle: AgentProcessHandle;
  /** Resolves once the host's report was accepted and the started process bound to it; rejects with the refusal. */
  ready: Promise<CodexSshAccepted>;
  /** Stop the launch there and confirm it; fails with `remote-cleanup-unconfirmed` when it cannot. */
  cleanup: () => Promise<void>;
}

/**
 * `withHeartbeat` (#1130): `stdin` wrapped in a writer that forwards Orrery's lines and, while it is
 * between lines, adds the heartbeat, until the input ends.
 */
function withHeartbeat(stdin: Writable, intervalMs: number, ended: Promise<unknown>): Writable {
  let atLineStart = true;
  let writing = 0;
  const timer = setInterval(() => {
    if (atLineStart && writing === 0 && !stdin.destroyed && !stdin.writableEnded) stdin.write(`${CODEX_SSH_PING}\n`);
  }, intervalMs);
  timer.unref();
  const stopBeat = () => clearInterval(timer);
  void ended.then(stopBeat, stopBeat);
  stdin.once("close", stopBeat);
  const relay = new Writable({
    write(chunk: Buffer | string, encoding, callback) {
      const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
      if (text.length) atLineStart = text.endsWith("\n");
      writing++;
      stdin.write(chunk, encoding, (error) => {
        writing--;
        callback(error ?? null);
      });
    },
    final(callback) {
      stopBeat();
      stdin.end(() => callback());
    },
    destroy(error, callback) {
      stopBeat();
      stdin.destroy(error ?? undefined);
      callback(error);
    },
  });
  relay.on("error", () => undefined);
  return relay;
}

/**
 * Start `codex app-server` on `host` (see the module comment): ssh in its own process group,
 * the environment first on stdin, the host's report checked against the pins, go, the binding,
 * then the app-server's stdio.
 */
export function codexSshLaunch(o: CodexSshLaunchOptions): CodexSshLaunch {
  const { host, agentId } = o;
  const pins = o.pins ?? CODEX_SSH_PINS;
  const heartbeat = o.heartbeat ?? CODEX_SSH_HEARTBEAT;
  const packagePaths = codexSshPackagePaths(pins);
  const token = codexSshToken();
  const script = codexSshRemoteScript({
    agentId,
    hostId: host.id,
    command: o.command,
    args: o.args,
    cwd: o.cwd,
    names: Object.keys(o.env),
    withheld: o.withheld,
    token,
    heartbeat,
    packagePaths,
  });
  const child = spawn(host.spec.sshBinary, sshArgs(host, script), {
    env: sshEnv(),
    stdio: ["pipe", "pipe", "pipe"],
    detached: true,
    windowsHide: true,
  });
  const tail = new StderrTail();
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (d: string) => tail.push(d));
  child.stdin.on("error", () => undefined);
  let sshExit: ProcessExit | undefined;
  let spawnFailed = false;
  const sshExited = new Promise<ProcessExit>((resolve) => {
    child.once("exit", (code, signal) => {
      sshExit = { code, signal };
      resolve(sshExit);
    });
    child.once("error", () => {
      // ssh itself never started: nothing can run there.
      if (child.pid === undefined) {
        spawnFailed = true;
        sshExit = { code: null, signal: null };
        resolve(sshExit);
      }
    });
  });
  // First on stdin, ahead of anything else.
  child.stdin.write(codexSshEnvInput(o.env));

  // `exited` settles once ssh ended and the host confirmed the launch is stopped.
  let confirmed = false;
  let attempt: Promise<CodexSshStop> | undefined;
  let resolveExited!: (exit: ProcessExit) => void;
  const exited = new Promise<ProcessExit>((r) => (resolveExited = r));
  const settle = () => {
    if (sshExit && (confirmed || spawnFailed)) resolveExited(sshExit);
  };
  const stop = (): Promise<CodexSshStop> => {
    if (confirmed || spawnFailed) return Promise.resolve({ stopped: true });
    return (attempt ??= codexSshStop(host, token).then((r) => {
      attempt = undefined;
      if (r.stopped) confirmed = true;
      settle();
      return r;
    }));
  };
  void sshExited.then(() => {
    settle();
    void stop();
  });

  let stdin: Writable | undefined;
  const ready = new Promise<CodexSshAccepted>((resolve, reject) => {
    const report: CodexSshReport = { files: new Map() };
    let accepted: CodexSshAccepted | undefined;
    let buffered = Buffer.alloc(0);
    let done = false;
    const finish = (error?: OrreryError) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      child.stdout.off("data", onData);
      if (error) {
        child.stdin.end();
        reject(error);
      }
    };
    const onData = (chunk: Buffer) => {
      buffered = Buffer.concat([buffered, chunk]);
      for (let nl = buffered.indexOf(10); nl >= 0 && !done; nl = buffered.indexOf(10)) {
        const line = buffered.subarray(0, nl).toString("utf8");
        buffered = buffered.subarray(nl + 1);
        if (!accepted) {
          const read = codexSshReportLine(line, report);
          if (read === false)
            return finish(
              new OrreryError(
                "AGENT_PROTOCOL",
                `agent ${agentId}: host ${host.id} answered Orrery's checks with output Orrery does not know; Codex was not started`,
                { agentId, host: host.id },
              ),
            );
          if (read !== "end") continue;
          const verdict = codexSshVerdict(host.id, report, pins, packagePaths);
          if ("refusal" in verdict) return finish(o.imageRefusal(verdict.target, verdict.refusal, verdict.details));
          accepted = verdict;
          child.stdin.write(`${CODEX_SSH_GO}\n`);
          continue;
        }
        if (line !== `${CODEX_SSH_REPORT} bound`)
          return finish(
            new OrreryError(
              "AGENT_PROTOCOL",
              `agent ${agentId}: host ${host.id} did not confirm the Codex it started; Orrery does not talk to it`,
              { agentId, host: host.id },
            ),
          );
        finish();
        child.stdout.pause();
        if (buffered.length) child.stdout.unshift(buffered);
        stdin = withHeartbeat(child.stdin, heartbeat.intervalMs, sshExited);
        resolve(accepted);
        return;
      }
    };
    const timer = setTimeout(
      () =>
        finish(
          new OrreryError("AGENT_TRANSPORT", `agent ${agentId}: host ${host.id} did not start Codex in time`, {
            agentId,
            host: host.id,
          }),
        ),
      o.startTimeoutMs ?? host.spec.connectTimeoutMs + START_MARGIN_MS,
    );
    child.stdout.on("data", onData);
    void sshExited.then((exit) =>
      finish(
        spawnFailed
          ? new OrreryError("AGENT_TRANSPORT", `cannot start ssh for host '${host.id}'`, { hostId: host.id })
          : startExit(agentId, host.id, o.command, o.cwd, exit, o.imageRefusal, accepted?.target ?? "unknown"),
      ),
    );
  });
  ready.catch(() => undefined);

  const handle: AgentProcessHandle = {
    get stream(): never {
      throw new Error("the Codex app-server does not speak ACP");
    },
    stdio(): { stdin: Writable; stdout: Readable } {
      if (!stdin) throw new Error("the Codex app-server on the SSH host has not started yet");
      // Paused while the report was read; it flows again once its reader is attached (resume
      // takes effect on the next tick).
      child.stdout.resume();
      return { stdin, stdout: child.stdout };
    },
    pid: child.pid,
    exited,
    stderrTail: () => tail.text(),
    kill: (signal: NodeJS.Signals = "SIGTERM") => {
      killIfRunning(child, signal);
      void stop();
    },
  };
  const cleanup = async () => {
    killIfRunning(child, "SIGTERM");
    const r = await stop();
    if (!r.stopped) throw codexSshCleanupUnconfirmed(agentId, host.id, r.reason ?? "unknown");
    if (!sshExit) {
      killIfRunning(child, "SIGKILL");
      await Promise.race([sshExited, new Promise((r) => setTimeout(r, 2_000).unref())]);
    }
    if (!sshExit)
      throw new OrreryError("AGENT_TRANSPORT", "agent cleanup incomplete: the ssh connection did not exit", {
        agentId,
        host: host.id,
      });
    settle();
  };
  return { handle, ready, cleanup };
}

/** This machine's view, read from `/proc`; `undefined` where there is none to read. */
export function codexLocalView(): CodexSshView | undefined {
  try {
    return {
      bootId: readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim(),
      mntNs: readlinkSync("/proc/self/ns/mnt"),
    };
  } catch {
    return undefined;
  }
}

/**
 * Whether a thread's writable roots on an SSH host can be checked against Orrery's protected files
 * on its own machine: `same-view` when the host is this kernel in this mount namespace, so paths
 * mean the same files on both ends and the caller checks them as on Orrery's own machine; otherwise
 * why not, and a session with writable roots is refused. On another kernel Orrery has no trusted
 * evidence of where storage is backed (a file system's type names its format, not whether its
 * storage is shared with Orrery's machine), so a writable session there is held until it does.
 */
export function codexSshSeparation(
  hostId: string,
  remote: CodexSshView,
  local: CodexSshView | undefined,
): "same-view" | { problem: string } {
  if (!local)
    return {
      problem: `Orrery cannot read its own machine's kernel and mount namespace to compare with host ${hostId}`,
    };
  if (remote.bootId !== local.bootId)
    return {
      problem:
        `host ${hostId} runs another kernel, and Orrery has no trusted evidence that its storage is apart from Orrery's own machine; ` +
        `a session there that can write is not supported yet (a read-only one is)`,
    };
  return remote.mntNs !== "" && remote.mntNs === local.mntNs
    ? "same-view"
    : { problem: `host ${hostId} runs on Orrery's own kernel in another mount namespace (a container, say)` };
}
