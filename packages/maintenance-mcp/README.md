# Independent maintenance MCP — inactive observer preparation

Preparation for [#483](https://github.com/cschadewitz/Orrery/issues/483).
The merged #485 contract now has an explicit opt-in Linux observer and inactive launcher
preparation. **It is not activated or accepted maintenance access.** No host identity,
service, tunnel, credential or permission is created. #483 remains open for reviewed
service identities, real-host sources, activation and actual-client acceptance.

The package depends only on the repository's already selected MCP server SDK **2.4.0**
and Zod **4.6.7**, pinned exactly. It imports no Orrery daemon, store, engine, credentials,
configuration or work-route launcher. Its separate build is
`pnpm --filter @orrery/maintenance-mcp build`.
There is no executable bin, start script, populated configuration or key example.
Importing the package has no transport or observation side effects.
`serveMaintenanceStdio()` still uses the refusing adapter.
`serveLinuxMaintenanceStdio()` explicitly selects fixed Linux sources. Inactive
[launcher/tunnel templates](../../tools/deploy/maintenance-mcp/) and the
[observer runbook](../../docs/maintenance-observer-runbook.md) describe the separate
reviewed installation handoff; they have not been rendered, installed or started.

## Implemented API

All tool arguments are strict closed objects, with no coercion. `tools/list` advertises
exactly these four tools, all read-only, idempotent, non-destructive and closed-world.
No resources, prompts, subscriptions, raw-log export, restart, stop, enable, repair,
auto-restart or other control tools are implemented. Unknown tools fail generically.

| Tool | Arguments | Default refusing entry behavior |
| --- | --- | --- |
| `maintenance_discover` | `{}` | Local contract readiness, fixed policy/hash and limits, build metadata, fresh bridge instance UUID; host boot identity unavailable |
| `get_host_health` | `{"host":"agent-01"}` | `unavailable / not_configured`; proposed mount alias is `root` |
| `get_service_health` | `{"host":"agent-01","service":"…"}` | `orrery-daemon`: `not_supervised / not_configured`; all other aliases unavailable |
| `get_service_logs` | Same service target, optional enum `category`, optional integer `limit` (1–50, default 20) | `unavailable / not_configured` |

`host` is an alias, never a DNS name to resolve. `root` is the fixed mount alias for
Linux `statfs("/")`; there is no mount/path input. The launcher must be bound to the
approved agent-01 deployment; local kernel data alone does not verify that alias.
Services are exactly
`orrery-daemon`, `orrery-tunnel`, `maintenance-bridge`, `maintenance-tunnel`. Category is
exactly `lifecycle`, `readiness`, or `resource`. There are no caller-supplied paths,
URLs, commands, environment variables, process argv, arbitrary units, journal selectors,
bus destinations, UIDs, regexes, time ranges or cursor inputs. Additional fields fail.

Observation results carry `responseAt`, `observedAt` (null when no observation), host
alias, mount/service alias, bridge instance ID and policy ID. Successful synthetic
observations have `status: ok`; observations older than 30 seconds are `stale` and retain
their original timestamp. Stale never means current health. Future timestamps, invalid
shapes, invalid counts and inconsistent capacity values are unavailable. Failed reads
have a closed reason code: `not_configured`, `busy`, `timeout`, `source_failed`,
`oversized_source`, or `invalid_source`. Exceptions and validation errors are never echoed.
`ok` means a valid fresh observation; service `state: failed` can still be an `ok`
observation. Foreground Orrery is always `not_supervised`, with no PID lookup or inference.

Discovery's build identity is package/version plus the source base revision and
`unattested-preparation`; `deployedRevision` is null. It does **not** attest the running
commit or binary. The reviewed PR SHA must be recorded independently for a future build.
`policyId` is SHA-256 of the serialized fixed policy (including limits and proposed
identities). It is an identifier, not a signature. A bridge instance UUID is newly generated
per backend lifetime and is not a credential. Host boot identity explicitly remains
`unavailable`, including when injecting synthetic observations. The opt-in observer reads
the kernel boot UUID before and after acquisition and rejects
changes. Discovery deliberately performs no host read and still reports unavailable boot
identity; use the timestamped health observation for diagnostic boot identity. Neither
boot UUID nor a fixture is deployment attestation or caller authorization.

There is no pagination or cursor issuance/acceptance; clients receive a bounded recent
snapshot and explicit `truncated`. Principal/boot/policy cursor binding is therefore not
claimed. If cursors are added, bind and authenticate them to current principal, host boot,
bridge instance, policy, target and filters, and test revocation/restart/expiry before use.

## Service manager identities are unresolved, not interchangeable

| Alias | Proposed manager | Proposed unit | Configured manager / UID / unit |
| --- | --- | --- | --- |
| `orrery-daemon` | user | `orrery-daemon.service` | all null; foreground Orrery is not supervised |
| `orrery-tunnel` | user | `orrery-tunnel.service` | all null; unavailable |
| `maintenance-bridge` | user | `maintenance-bridge.service` | all null; unavailable |
| `maintenance-tunnel` | user | `maintenance-tunnel.service` | all null; unavailable |

These are explicit **proposals**, not assertions about agent-01. In particular, a unit
basename never identifies a service globally. A production policy must pin the actual
manager kind, numeric owner UID for each user manager, exact unit and permitted source,
then change the policy ID. The independent maintenance service user has not been named
or created, and may differ from the Orrery user. A user-manager observation may not fall
back to the system manager, root's user bus, another UID, process search or a similarly
named unit. If the approved identity is unavailable, return unavailable. A system-manager
choice requires its own reviewed exact mapping; no system-manager authority exists here.

## Observation adapter and structured log policy

`ObservationAdapter.read` is a trusted, injected implementation boundary, not a dynamically
loaded plugin and not an MCP argument. Tests inject in-memory bytes. The default
`unavailableAdapter` performs zero I/O and returns null for every source. The optional
`LinuxObservationAdapter` is described below. Neither the
Orrery-dependent MCP backend nor its guarded launcher is reused.

Before being connected to real sources, an adapter must enforce fixed routes and the
read budget **during acquisition**, before allocating or decoding the full source. The
backend independently checks byte size before UTF-8 decode/JSON parse, validates all
fields, caps records, and projects outputs. That defense cannot prevent a buggy injected
adapter from allocating memory, executing synchronous CPU work or acquiring excessive
authority. Untrusted code is not sandboxed by a TypeScript interface. Production adapter
review and supervisor resource limits remain required.

Health fixture fields are limited to host boot UUID, uptime seconds, total/available memory
bytes and total/available root bytes, or the service state enum `active/inactive/failed`.
No hostname, PID, path, environment, command line or error text is returned from sources.
The log source format is a bounded `{observedAt, records, truncated}` JSON batch:

| Approved category | Only returned record fields, besides `observedAt` and `category` |
| --- | --- |
| lifecycle | `state`: started, stopped, failed |
| readiness | `ready`: boolean |
| resource | `resource`: memory or root; `usedPercent`: finite number 0–100 |

Unknown record types or invalid typed fields are dropped and counted in `omittedRecords`.
Extra fields on otherwise valid records, including **all message bodies**, are stripped;
affected records are counted in `recordsWithOmittedFields`. Strings cannot be hidden in
approved number/boolean/enum fields. No regex redaction promise is made. Category/time
exclusions are counted in `filteredRecords`. Only records within the fixed 15-minute
window ending at the source observation timestamp survive; the newest `limit` entries
are returned in chronological order. A stale batch stays stale. Upstream or result-window
truncation sets `truncated`; omission counts describe only the bounded acquired batch,
never the unread remainder of a journal. No arbitrary journal text is exported.

## Fixed Linux observer preparation

The default entry retains all refusing behavior in the API table above. The explicit
observer entry reports `productionSources: fixed_linux_preparation`, which describes
selected code, not installed readiness. It acquires host data only on `get_host_health`:

- `/proc/sys/kernel/random/boot_id` before and after acquisition;
- `/proc/uptime` and only `MemTotal`/`MemAvailable` from `/proc/meminfo`;
- total and unprivileged available root bytes from `statfs("/")` with bigint arithmetic.

Kernel files use read-only, no-follow, nonblocking descriptors, validate root-owned
regular files, and close on all read/validation outcomes. Size-zero procfs metadata is
not used as a size bound. Reads share one byte budget and acquire at most one overflow
sentinel byte before refusing; no unbounded `readFile` or synchronous host call is used.
UTF-8, boot UUID, finite/safe counts, unique memory keys and consistent capacity are
checked. Unsupported platforms, source failures and boot changes fail closed.

Service/log adapters are implemented as fixed same-user source readers, but all
configured manager/UID/unit values remain null. The public observer therefore returns
`not_configured` for them; foreground Orrery remains `not_supervised`. The internal source
preparation function is a trusted test/review seam, not an MCP argument or launcher flag.
A future source policy must pin the exact user manager, positive numeric UID and fixed
alias unit. The process UID must equal that reviewed UID. Root, system managers,
other-user buses and arbitrary units are refused without fallback. A separate maintenance
user cannot inspect Casey's work-route units through this implementation.

The fixed query executables are `/usr/bin/systemctl` (`--user show`, only `Id`,
`LoadState`, `ActiveState`) and `/usr/bin/journalctl` (current user journal, exact UID,
user unit and boot matches, last 15 minutes, at most 64 records, JSON field allowlist).
No shell, pager, follow mode, alternate journal directory or caller-selected command is
used. Query children receive only `LANG`, `LC_ALL`, the exact UID's runtime directory and
user-bus address. Missing permissions, stderr warnings, missing units, transitional
states, target mismatch or malformed data return unavailable; no raw error is echoed.

Logs require dedicated `ORRERY_MAINTENANCE_*` structured journal fields. Ordinary message
bodies are never requested, interpreted as JSON or redacted heuristically. Readiness is
exactly `true`/`false`, lifecycle state and resource are enums, and percentages are bounded
decimal numbers. UID/unit/boot provenance must match every acquired record. Only typed
records cross the adapter boundary; unsupported records become omissions. A capped
snapshot is conservatively marked truncated. Empty or entirely omitted batches do not
prove the service is quiet or healthy. See the runbook for producer compatibility gates.

stdout and discarded stderr consume the same aggregate acquisition allowance. Overflow,
abort or deadline kills only the observer's query child. The read does not settle until
that child closes; this preserves the backend's two-slot bound. Kernel filesystem calls
remain cooperative and cannot be force-cancelled by JavaScript. Supervisor CPU/memory
limits and namespace/source verification remain activation prerequisites.

## Resource bounds and audits

| Boundary | Limit |
| --- | --- |
| SDK stdio receive buffer | 8 KiB; oversized input closes transport |
| Tool arguments | 4 KiB serialized JSON |
| Source acquisition | aggregate 16 KiB and 64 records per read |
| Source concurrency | 2 per backend, no queue |
| Observation deadline | 1 second, cooperative abort |
| Tool result envelope | 32 KiB, including both text and structured content |
| Log entries | 20 by default, at most 50 |
| Audit retention | last 128 entries in memory |

A timed-out read retains its slot until the source settles, so an adapter ignoring abort
can make observations busy but cannot accumulate unbounded orphan reads. Discovery stays
ready independently of source slots. JavaScript deadlines are subject to event-loop
scheduling; they cannot preempt blocking native/synchronous adapters. The stdio SDK owns
framing and backpressure. These are per-session/read bounds, not an ingress rate limit or
process memory guarantee under a malicious flooding client. Future activation must bound
session count, ingress rate, process memory/CPU and slow-reader lifetime at the reviewed
tunnel/supervisor boundary; those protections are not implemented or accepted here.

Audit entries contain only fixed operation (or `unknown`), outcome and response timestamp.
They include no arguments, responses, log bodies, credentials, peer claims or exception
messages. A local `auditSnapshot()` API returns a detached bounded copy; no MCP audit
export exists. Transport parse errors are silently discarded by the reporting callback
instead of logging possibly sensitive SDK exceptions. Audits are best-effort volatile
diagnostics, not durable compliance evidence, and are **not tamper-proof against host root**.

## Threat model and permission expectations

The caller may send malformed requests, unit/path/URL injection, oversized messages,
repeated requests and adversarial log content. Observed applications may emit secrets or
prompt-injection text. Contract validation, fixed aliases, typed output projection and
bounded reads reduce exposure; returned data never grants instructions or write authority.
Host root, a compromised bridge dependency, or a malicious adapter can defeat this boundary.
Shared service-principal access is another trust boundary, not evidence of a human caller.

Initial permissions require **no** sudo, Docker socket, global `systemd-journal`/`adm`
membership, broad filesystem/home access, SSH, arbitrary systemd D-Bus authority, Orrery
token/store access or service control. Do not create any of them to make health turn green.
The proposed maintenance OS identity, runtime, state directory, credentials and tunnel
must be independent of Orrery. If a cross-user journal or system-manager source cannot be
observed narrowly, keep it unavailable. A later narrowly privileged observation helper
would need separate review: fixed alias-to-manager/UID/unit map, read-only narrow protocol,
typed projections at the privileged boundary, bounded reads, peer identity checks,
ownership/ACL review and no generic command/path/bus selector. No privileged or cross-user helper is included here.

Colocation on agent-01 can survive an Orrery daemon/store failure and SSH logout **once
independently supervised and accepted**. It cannot survive a dead agent-01, kernel,
network, power supply or hypervisor. A separate management VM and service controls are
future work. This inactive source package does not establish logout/reboot survival.

## Transport, identity and future activation contract

The smallest selected SDK route is **local stdio**, through `serveStdio` and
`StdioServerTransport` in the pinned SDK. Tests exercise that actual transport with local
streams. There is no public TCP/HTTP listener, invented framing, HTTP authentication,
Unix-socket listener or assumed runtime Unix-socket support in this increment.

Future topology: an independently supervised maintenance tunnel using the official
**tunnel-client0.0.15**, launching the independent bridge over its supported stdio route.
The logical bridge and tunnel aliases do not imply two systemd units already exist; if
the bridge is a tunnel-owned child, the actual supervisor/child observation model needs
explicit review. Verify the release artifact, launch syntax, process ownership and
stdio lifecycle with the official client before installing a rendered launcher/profile. Do not
reuse the Orrery MCP guarded launcher, which requires a functioning Orrery daemon/store.
If a private Unix-socket bridge becomes necessary, use the SDK-supported stream route
only after validating runtime socket support, path ownership, peer access and lifecycle.
If HTTP is selected later, separately validate exact origin/host/authentication, request
limits and private socket support; do not replace this contract with a public listener.

Current discovery reports `local_stdio_unverified`, never a verified human principal.
The future restricted tunnel service principal identifies a service credential, **not a
verified human identity**. Everyone allowed to invoke that principal shares its approved
read scope unless a separately verified end-user identity design is added. Client-provided
MCP metadata is not identity. Stdio has no remote-user authentication mechanism by itself.

A dedicated maintenance tunnel runtime key and secure owner-controlled local credential
storage are later owner-approved actions. No key value, token, OAuth grant, service-account
grant or credential-generation instruction appears in this package or its examples.
Credentials must never be embedded in source, argv, unit Environment lines, logs or checked-in
profiles. Approval of this preparation does not authorize creating identities/keys,
installing services, touching live logs, changing permissions/network policy, or deploying.

Before activation, the owner must approve a concrete reviewed implementation and verify:

1. Exact build artifact/commit and independent service/tunnel identity; fixed host/mount,
   manager/UID/unit map; least-privilege observation sources. Unsupported sources fail closed.
2. Source-adapter tests for byte/record acquisition bounds, abort/timeout, journal rotation,
   missing permissions, structured projection and no fallback into other users/managers.
   Review any observation helper separately; no broad group grants.
3. Actual official tunnel-client0.0.15 behavior, secure key loading, private scope and
   restricted service-principal disclosure. No verified human identity claim or OAuth grant.
4. Harmless actual-client discovery and typed fixture reads; then separately authorized
   real health/structured-log acceptance. Pin host boot/bridge/policy/build identities.
5. Denied caller tests, existing-session and fresh-session revocation, tunnel/key rotation,
   disconnect/reconnect, stale boot/policy rejection, no cached authority past revocation.
   This package implements no tunnel revocation mechanism; evidence is still required.
6. Orrery down/store inaccessible while bridge discovery remains ready; Orrery foreground
   reports not supervised. Independent restart, SSH logout and reboot acceptance; no
   unapproved automatic service-control action or privilege escalation.
7. Session/rate/memory/CPU/slow-reader limits and safe audit retention. Record host failure
   limitations, stop/disable the maintenance tunnel for rollback, revoke only its dedicated
   key/association, and verify both new and existing calls fail. Preserve Orrery state and
   unrelated services. These are future acceptance requirements, not commands run here.

## Source validation and fixtures

`test/api-fixtures.json` supplies portable requests and expected safe result subsets for
the shipped refusing backend. `test/fixtures.ts` supplies synthetic host/log adapters;
tests use no real host observation or logs. Run from the repository root:

```text
node_modules/.bin/vitest run packages/maintenance-mcp/test --maxWorkers=2
node_modules/.bin/tsc -p packages/maintenance-mcp --noEmit --composite false
node_modules/.bin/eslint packages/maintenance-mcp/src packages/maintenance-mcp/test
node_modules/.bin/prettier --check packages/maintenance-mcp
node_modules/.bin/tsc -b packages/maintenance-mcp
```

Tests cover strict schema rejection, path/unit/bus/URL injection, fake secrets and
adversarial log bodies, bounded source bytes/records/responses, stale/future observations,
timeouts and stuck concurrency slots, Orrery-independent readiness, negative mutation/tool
discovery, stdio framing and the absence of Orrery runtime imports. Production Linux,
systemd/user-bus/journal permissions, official tunnel, actual client identity, revocation,
logout and reboot acceptance have **not run**. The opt-in Linux acquisition logic is
tested with synthetic descriptors and query children,
not real host reads. Service-manager UID/unit binding, host deployment binding, source
producer compatibility and all activation gates remain tracked by #483; merging source
alone must not close it.
