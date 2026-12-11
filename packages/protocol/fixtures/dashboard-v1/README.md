# Daemon dashboard read contract v1: shared fixtures

The canonical fixtures for the daemon dashboard's read contract (#2004, tracking #2002). Every
consumer decodes the same files: this package's tests (`test/dashboard-contract.test.ts`), the
daemon's facade tests, and the dashboard's web bundle, which renders its screens against them
before a daemon answers. The contract in code is [`src/dashboard.ts`](../../src/dashboard.ts); the
limits, primitives and the strict decoder it shares with the mobile contract are in
[`src/read-projections.ts`](../../src/read-projections.ts).

All values are invented. No packet was captured from a daemon, an account or a machine.
`example.invalid` is an inert reserved name.

| File | Holds |
| --- | --- |
| [packets.json](packets.json) | One canonical packet per kind, by id: `session` and `overview`, every part `ok`. Each is the `result` of one `dashboard.*` method. |
| [cases.json](cases.json) | Named variants of those packets: each part in each state, the `unchanged` answer, and the packets a consumer must refuse, with the reason. |

| Packet id | Method |
| --- | --- |
| `session` | `dashboard.session` |
| `overview` | `dashboard.overview` |

## Section states

Every part of the overview (`runs`, `attention`, `sessions`, `agents`, `host`) says how it stands:

| State | Meaning | What a screen shows |
| --- | --- | --- |
| `ok` | The part carries its `value`. | The value. A zero here is a real zero. |
| `forbidden` | The caller lacks the part's grant. | "No access", for that part only. |
| `unavailable` | The daemon cannot supply it; `reason` is `no-source`, `busy` or `failed`. | That it is unavailable, and whether asking again can help. |
| `not-measured` | Nothing on this daemon measures it. | "Not measured". |

An absent value is never zero. The cases hold each part in each state, so a screen can be checked
against all of them. In protocol 2.150 a daemon answers `ok`, `forbidden` and `unavailable` for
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
