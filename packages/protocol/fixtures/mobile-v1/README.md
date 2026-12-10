# Mobile read contract v1: shared fixtures

The canonical fixtures for the mobile companion's read contract (#472). Every consumer decodes
the same files: this package's tests today (`test/mobile-contract.test.ts`), the Swift package
later, by relative path and without a copy. The contract in code is
[`src/mobile.ts`](../../src/mobile.ts).

All values are invented. No packet was captured from a daemon, account, device or private
artifact. `example.invalid` is an inert reserved name; even the hostile artifact example must
never be fetched or opened.

| File | Holds |
| --- | --- |
| [packets.json](packets.json) | One canonical packet per kind, by id: `session`, `runs` (all eight run statuses), `approvals` (one item per known source) and `artifact` (inert text). Each is the `result` of one `mobile.*` method. |
| [notifications.json](notifications.json) | `mobile.invalidated` notifications, by id, as the daemon's notification message. |
| [local.json](local.json) | What a client holds and the wire never carries: connection states and sanitized read failures. No decoder in `src/mobile.ts` reads these; the scenarios deliver them. |
| [cases.json](cases.json) | Named variants of the three files above. |
| [scenarios.json](scenarios.json) | Ordered deliveries and local lifecycle events for a client's recovery reducer. |

| Packet id | Method |
| --- | --- |
| `session` | `mobile.session` |
| `runs` | `mobile.runs`, and `mobile.run` with one item |
| `approvals` | `mobile.attention` |
| `artifact` | `mobile.artifact` |

## Cases

Start with a deep copy of the fixture named by `base`, then apply `changes` in order. `path` is a
JSON Pointer; assign `value`, or delete the member when `remove` is `true`. Array indices are
zero-based. This is a small patch dialect for fixtures, not a runtime patch format.

- `decode: "accept"` means the result decodes. It does **not** mean a session may show it: the
  wrong-host, wrong-principal, wrong-enrollment and artifact-substitution cases decode and must
  then fail the identity and resource checks a client makes before rendering.
- `decode: "reject"` cases carry `reason`, one of `MOBILE_REJECT_REASONS` in `src/mobile.ts`. A
  consumer refuses the case with that reason, before anything is shown.
- An additive unknown field decodes and is dropped. The canonical packets hold only fields the
  contract names, and a test holds them to that.
- An attention item with an unknown `source` decodes to a generic row (`source`, `runId`,
  `openedAt`). The rest of the packet is unchanged.

The byte-level rules have no fixture file, because JSON cannot hold them: duplicate keys, invalid
UTF-8, a number such as `1e400`, an oversized body, nesting past 16, 100 and 101 rows, and 16 KiB
of artifact text measured in UTF-8 bytes. Each consumer's tests generate those.

## Scenarios

Each `deliver` step names a fixture or case id. `generation` and `ticket` model the client's own
request ordering; the server issues neither. The `expected` lines are what a client's reducer
and screens must do. This package checks only that every reference resolves.

## History

These files began as the preparation for the read-only pilot
(`docs/archive/preparation/swiftui-readonly-pilot/`), whose `contract.md` still explains the
payloads, limits and recovery. They differ from that draft where the design chose to:

- Packets answer JSON-RPC methods, not REST routes. An invalidation is a notification and a
  failed read is a protocol error, so neither is a packet kind.
- Field names follow `src/mobile.ts` (`runId`, `state`, `owner`, `evidence.completeness`).
- `source` on an attention item is an open name.
- `approvals` carries `waiting`, the daemon's one count of what waits on a person.
