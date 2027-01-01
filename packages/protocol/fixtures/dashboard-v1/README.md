# Daemon dashboard read contract v1: shared fixtures

The canonical fixtures for the daemon dashboard's read contract (#2004, #2005 and #2007, tracking #2002). Every
consumer decodes the same files: this package's tests (`test/dashboard-contract.test.ts`), the
daemon's facade tests, and the dashboard's web bundle, which renders its screens against them
before a daemon answers. The contract in code is [`src/dashboard.ts`](../../src/dashboard.ts); the
limits, primitives and the strict decoder it shares with the mobile contract are in
[`src/read-projections.ts`](../../src/read-projections.ts).

All values are invented. No packet was captured from a daemon, an account or a machine.
`example.invalid` is an inert reserved name.

| File | Holds |
| --- | --- |
| [packets.json](packets.json) | One canonical packet per kind, by id, every part `ok`. Each is the `result` of one `dashboard.*` method. |
| [cases.json](cases.json) | Named variants of those packets: each part in each state, the `unchanged` answer, and the packets a consumer must refuse, with the reason. |
| [invalidations.json](invalidations.json) | The params of `dashboard.invalidated` notifications (protocol 2.94): the ones a consumer reads, and the ones it must refuse, with the reason. |

| Packet id | Method |
| --- | --- |
| `session` | `dashboard.session` |
| `overview` | `dashboard.overview` |
| `runs` | `dashboard.runs` |
| `run` | `dashboard.run` |
| `attention` | `dashboard.attention` |
| `agents` | `dashboard.agents` |
| `fleet` | `dashboard.fleet` (a hub only) |
| `files` | `dashboard.files` (with the `remote-files` flag on too) |

`session` and `overview` are as protocol 2.92 introduced them (packet schema minor 0). The four
row packets came with 2.93 and say schema minor 1; a daemon on 2.93 says minor 1 on all six.

`fleet` came with protocol 2.96 (#2012) and says schema minor 2: a hub's members, each with
its state (`current`, `stale`, `never`, `refused`, `identity-changed`, `unsupported`,
`forbidden`), a fixed `reason` when it is not current, and the overview it last gave when it
answered (its own `asOf` and `revision`, without its `context`). The `fleet-*` cases hold each
state and the shapes a consumer must refuse: an overview on a member that never answered, a
time on a refused one, a reason in free text, a member listed twice, more than 16.

`files` came with protocol 2.197 (#2547) and says schema minor 5: a run's deliverables and what its
agents returned, each with a name, a type, a size and either an opaque `file` for the address of its
bytes or the sentence in `omitted`. A text to show has a `revision`: when it changes, what is shown is
no longer the file. The `files-*` cases hold the list a hub relays (no `file`), and
refuse an address on a file that is not sent, an address that is more than one plain path part, a
preview that would render markup and a text to show without its revision.

## Section states

Every part of the overview (`runs`, `attention`, `sessions`, `agents`, `host`) and every part of
a row packet (`runs.runs`, `run.run`, `run.attention`, `attention.attention`, `agents.agents`,
`agents.sessions`, `agents.liveSessions`, `files.files`) says how it stands:

| State | Meaning | What a screen shows |
| --- | --- | --- |
| `ok` | The part carries its `value`. | The value. A zero here is a real zero. |
| `forbidden` | The caller lacks the part's grant. | "No access", for that part only. |
| `unavailable` | The daemon cannot supply it; `reason` is `no-source`, `busy` or `failed`. | That it is unavailable, and whether asking again can help. |
| `not-measured` | Nothing on this daemon measures it. | "Not measured". |

An absent value is never zero. The cases hold each part in each state, so a screen can be checked
against all of them. In protocol 2.92 a daemon answers `ok`, `forbidden` and `unavailable` for
whole parts; `not-measured` is part of the contract for a part nothing measures, and a host metric
the platform does not supply keeps its own status inside the snapshot (`host-metric-unsupported`).

## Unchanged, and what a count is

`overview-unchanged` is the answer to `since` at the current revision. It says every count and
every discrete state in the packet the consumer holds is still current, a host metric's `status`
included: a metric that turns `stale` moves the revision even when no new sample was taken. Ages
are not in the revision. A screen that shows one adds the time between the two packets' `asOf` and
never works a status out of it.

The eight run counts are separate reads, not one atomic snapshot. A run that changes status while
they are taken can be counted twice or not at all in one packet, and `total` is the sum of the
eight as read. A screen shows them as counts, and the next packet corrects them.

## Rows

The row packets hold status and structure, and the fixtures hold nothing else: no launch
variable, prompt, output, artifact, question, option, path or error text appears in any of them,
because no row has a field for one. The `*-unknown-field` cases add such fields and expect them
dropped.

- A list row (`runs`) has `steps` and `artifacts` `omitted`, and `currentStep` without a step id.
  The `run` packet lists the steps and names the step.
- `hostId` beside an agent is there only when the caller was told it. The `*-without-host` cases
  are what a caller without `agents.read` gets.
- `restartRequired` is not an empty list. `runs-restart-required` and
  `attention-restart-required` tell a screen to drop its cursors and read page one;
  `runs-page-empty` is a real empty page.
- `waiting` on an attention page is the daemon's count, never the length of `items`
  (`attention-page-truncated`). Failures are listed and not counted.
- An attention item from a source a build does not know decodes as the generic row
  (`attention-unknown-source`). An item from a known source that lacks a field fails the packet.
- A failure is a code. The `*-failure-text` cases put text there and are refused.
- A page of rows and the count beside it are separate reads, not one snapshot.

## Invalidations

`invalidations.json` is a list of `dashboard.invalidated` params, each whole (no `base`, no
patch). An invalidation says which collection to reread and holds nothing of it.

- `decode: "accept"` entries decode with `parseDashboardInvalidated`. `expectation` says what a
  screen rereads. Where `kept` is present the decoded value is `kept`, not `params`: the
  `unknown-field-dropped` entry adds a title, a status, text, a count, a time and a subscription
  id, and none of them survives.
- `decode: "reject"` entries are refused with `reason` and `path`. A screen that receives one
  does not ignore it: it rereads everything it shows.
- A `session` invalidation is the last one of a watch (`session-grant-changed`,
  `session-overflow`): reread `dashboard.session` and everything shown, then watch again.
- `seq` beside a `runId` is that run's `observedSeq`. A screen holding the run at that position
  or later has nothing to reread (`runs-one-run`).

## Cases

Start with a deep copy of the packet named by `base`, then apply `changes` in order. `path` is a
JSON Pointer; assign `value`, or delete the member when `remove` is `true`. This is a small patch
dialect for fixtures, the same one `fixtures/mobile-v1` uses, not a runtime patch format.

- `decode: "accept"` means the result decodes. It does **not** mean a session may show it: the
  `wrong-daemon` and `wrong-principal` cases decode and must then fail the identity check a client
  makes before rendering.
- `decode: "reject"` cases carry `reason`, one of `PROJECTION_REJECT_REASONS` in
  `src/read-projections.ts`, and where it is fixed, the `path` of the member that was refused. A
  consumer refuses the case with that reason before anything is shown. A refusal never carries the
  refused text.
- An additive unknown field decodes and is dropped. The canonical packets hold only fields the
  contract names, and a test holds them to that.
- The host snapshot is the exception: it is the closed shape `operator.hostResources` answers in,
  so a field it does not name fails the packet.

The byte-level rules have no fixture file, because JSON cannot hold them: duplicate keys, invalid
UTF-8, a number such as `1e400`, an oversized body and nesting past 16. Each consumer's tests
generate those.
