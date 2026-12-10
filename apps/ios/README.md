# Orrery for iPhone

The mobile companion's native code (#473, incubating flag `mobile-companion`). Today this is the
Swift package `OrreryKit`: the phone's wire decoder and session reducer for the mobile read
contract in [`packages/protocol/src/mobile.ts`](../../packages/protocol/src/mobile.ts). There is
no app target yet.

`apps/` is outside the pnpm workspace globs, so nothing here affects `pnpm install`, the
TypeScript build or the Node CI.

## Layout

```
apps/ios/
  OrreryKit/
    Package.swift              swift-tools-version 6.0; iOS 18, macOS 15; builds on Linux
    Sources/OrreryWire/        Codable models mirroring mobile.ts, and the strict decoder
    Sources/OrrerySession/     pure reducer: generations, tickets, watermarks, cache policy
    Tests/Fixtures/            test support: reads the shared fixtures by relative path
    Tests/OrreryWireTests/     every packet, every case in cases.json, the byte-level rules
    Tests/OrrerySessionTests/  every scenario in scenarios.json, the cache policy
```

- **OrreryWire** depends on Foundation only. `MobileWire.decodePacket` takes the reply's bytes
  and refuses, before building any model, what `decodeMobileJson` and `parseMobilePacket`
  refuse, with the same `MobileRejectReason` and, for `invalid`, the same path. Never decode a
  reply with `JSONDecoder` directly: the models' `Codable` conformance is for the phone's own
  storage and enforces none of the contract.
- **OrrerySession** is a pure function from state and event to state. It performs no I/O; the
  transport (a later package) performs the reads `needsRead` asks for and feeds the replies
  back as events.

The fixtures are never copied. The tests find `packages/protocol/fixtures/mobile-v1/` from
their own file location, so a fixture change is checked by the TypeScript and Swift suites at
once.

## Testing

On Linux, with Docker and nothing else installed:

```sh
docker run --rm -v "$PWD":/w -w /w/apps/ios/OrreryKit swift:6.0 swift test
```

Run it from the repository root: the tests read fixtures outside the package directory, so
mount the whole checkout. CI does the same in `.github/workflows/ios-kit.yml`, on every pull
request and push that touches `apps/ios/` or the fixtures, with warnings as errors.

On macOS with Xcode 16 or later:

```sh
cd apps/ios/OrreryKit && swift test
```

or open `apps/ios/OrreryKit/Package.swift` in Xcode and run the tests there.

## Known differences from the TypeScript decoder

- A `\u` escape that encodes a lone UTF-16 surrogate is refused as `invalid-json`. JavaScript
  keeps it; a Swift `String` cannot hold it, and altering an id is worse than refusing it.

## What comes next

1. The app shell: `project.yml` for XcodeGen (the `.xcodeproj` is generated in CI and never
   checked in), `App/` and an `OrreryUI` target with fixture-driven screens, simulator tests and
   the accessibility audit (`ios-app.yml` on a macOS runner).
2. `OrreryTransport` (URLSession RPC and WebSocket) and `OrreryVault` (Keychain, Secure
   Enclave), then pairing.
