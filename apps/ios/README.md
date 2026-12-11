# Orrery for iPhone

The mobile companion's native code (#473, incubating flag `mobile-companion`): the Swift package
`OrreryKit` and a thin app shell, "Orrery Companion", defined for XcodeGen. The app reads the
mobile read contract in [`packages/protocol/src/mobile.ts`](../../packages/protocol/src/mobile.ts)
and acts on nothing: every screen says "View only. Use Orrery on your desktop to act."

The app pairs with a daemon over the tailnet and reads it live (`LiveCompanionView`). The shared
fixtures, labelled "Synthetic preview" on every screen, are played instead when a launch argument
names a fixture screen or connection, which is how the simulator tests reach each screen.

`apps/` is outside the pnpm workspace globs, so nothing here affects `pnpm install`, the
TypeScript build or the Node CI.

## Layout

```
apps/ios/
  project.yml                  XcodeGen: the app, its unit tests and its UI tests (iOS 18)
  App/                         the app shell: picks a data source, hands snapshots to OrreryUI
  AppTests/                    unit tests hosted in the app (bundled fixtures, launch routing)
  AppUITests/                  XCUITest: every screen, two text sizes, accessibility audit, the alert
  Push/attention-*.apns       the attention alerts (waiting, failed) the simulator tests send with `simctl push`
  OrreryKit/
    Package.swift              swift-tools-version 6.0; iOS 18, macOS 15; builds on Linux
    Sources/OrreryWire/        Codable models mirroring mobile.ts, and the strict decoder
    Sources/OrrerySession/     pure reducer: generations, tickets, watermarks, cache policy
    Sources/OrreryVault/       Keychain, Secure Enclave key, protected summary cache, proof bytes
    Sources/OrreryTransport/   JSON-RPC over URLSession, /socket and mobile.watch, SessionDriver
    Sources/OrreryPairing/     scanned payload, claim, code, delivery proof, renewal, lifecycle
    Sources/OrreryPush/        attention alerts: payload, APNs environment, registration, the tap
    Sources/OrreryDesign/      Tokens.swift (GENERATED) and its SwiftUI face
    Sources/OrreryUI/Model/    what each screen may show, and its words; Foundation only
    Sources/OrreryUI/Views/    the SwiftUI screens, behind #if canImport(SwiftUI)
    Tests/Fixtures/            test support: reads the shared fixtures by relative path
    Tests/OrreryWireTests/     every packet, every case in cases.json, the byte-level rules
    Tests/OrrerySessionTests/  every scenario in scenarios.json, the cache policy
    Tests/OrreryDesignTests/   the generated tokens: eight statuses, glyph and word, both themes
    Tests/OrreryUIModelTests/  the screen models over every connection fixture, live snapshots
    Tests/OrreryVaultTests/    SHA-256, pairing code and proof bytes against the daemon's vectors
    Tests/OrreryTransportTests/ stubbed RPC and socket: errors, origin, watch, cache, revocation
    Tests/OrreryPairingTests/  payload, claim, code, delivery and renewal against a stub daemon
    Tests/OrreryPushTests/     the alert template, environment, register and unregister, re-pairing races, strings
    Tests/Vectors/             pairing-vectors.json and the TypeScript that generates it
```

- **OrreryWire** depends on Foundation only. `MobileWire.decodePacket` takes the reply's bytes
  and refuses, before building any model, what `decodeMobileJson` and `parseMobilePacket`
  refuse, with the same `MobileRejectReason` and, for `invalid`, the same path. Never decode a
  reply with `JSONDecoder` directly: the models' `Codable` conformance is for the phone's own
  storage and enforces none of the contract.
- **OrrerySession** is a pure function from state and event to state. It performs no I/O; the
  transport (a later package) performs the reads `needsRead` asks for and feeds the replies
  back as events.
- **OrreryDesign** is generated from `packages/design/tokens.json` and `semantics.json` by
  `pnpm run design:build` (`packages/design/build-swift-tokens.js`); `pnpm run design:check`
  fails CI when it is stale. Never edit `Tokens.swift`. It carries both themes' colours, spacing,
  radii, the type styles and the words and glyphs of the run statuses, connection states, state
  views and object kinds. A type style is set in the system face at the size of the Dynamic Type
  text style its `dynamicType` names, so text scales up to the largest accessibility size.
  `Color.orrery(.statusFailed)` and `.orreryText(.caption)` are the only ways a screen names a
  colour or a type style.
- **OrreryUI** holds the screens from
  [screens.md](../../docs/archive/preparation/swiftui-readonly-pilot/screens.md): Attention,
  Approval summary, Runs, Run detail, Safe artifact and Connection, each led by the view-only
  notice. Screens are scrolling columns of cards (`ScreenColumn`, `CardSection`), not `List`,
  and the notice scrolls with them: the simulator's accessibility audit measured list text and
  text pinned under an overlaid notice as not following Dynamic Type. `Model/` decides what may be shown (`CompanionSnapshot.availability`: loading,
  blocked with the reason, or content with a freshness notice) and prints the words and counts;
  `Views/` only draws it. A status is always `StatusLabel`: the glyph and the word from the
  semantics, coloured by its token, never colour alone. The glyph is `OrreryGlyph`, drawn as
  decoration in the word's type style and hidden from VoiceOver. Rows have a compact and a large
  variant: at accessibility sizes the status moves under the text instead of clipping it.
  Artifact text is `Text(verbatim:)`: no Markdown, no link detection, nothing fetched.
- **OrreryVault** keeps the device credential in the Keychain
  (`kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly`, never synchronised) and the device key in
  the Secure Enclave (`SecureEnclave.P256`; a software P-256 key on the simulator only). The bytes
  the key signs (`ProofMessage`) and the six-digit code (`PairingCode`, SHA-256 over the key's
  SPKI DER, `|` and the pairing id) are plain Swift, held on Linux to vectors that the daemon's
  own TypeScript wrote (`Tests/Vectors/generate-pairing-vectors.ts`). The summary cache is one
  file: at most 100 runs, 100 attention rows and 1 MiB, 15 minutes old at most, excluded from
  backup and written with complete file protection.
- **OrreryTransport** talks to one origin, pinned from the pairing payload (`PinnedOrigin`, the
  daemon's `PairingEndpointSchema` minus `http` and IPv6 literals): `POST /rpc` with the bearer in
  the `Authorization` header, an ephemeral URLSession that never follows a redirect, every answer
  read by the strict reader, and errors mapped to the local states of `local.json`
  (`AUTH_INVALID` and `AUTH_REQUIRED` are `REVOKED`, `AUTH_FORBIDDEN`, `RUN_NOT_FOUND` and
  `ARTIFACT_MISSING` are `DENIED`, `MOBILE_UNAVAILABLE` and `MOBILE_RATE_LIMITED` are
  `UNAVAILABLE`). `SessionDriver` opens `/socket`, calls `mobile.watch`, then reads the session
  and the collections its capabilities allow, feeds every reply to the reducer under its ticket,
  rereads on `mobile.invalidated`, and handles the close codes: 4401 rereads (a revoked
  credential then answers `AUTH_INVALID`), 4403 rereads and parks the socket, 4409 parks it until
  the next foreground. It writes the cache after each applied packet and quarantines it on a new
  policy revision (`pendingPolicyRevision`), a denial, an identity mismatch or a revocation:
  first a durable marker (a small file beside the cache and, on the phone, a Keychain item), then
  the purge. While a marker exists, or a purge is unconfirmed, nothing is restored or saved; a
  later launch purges again and lifts the marker only after a live `mobile.session` read verifies
  the enrollment and policy. A marker that cannot be read counts as present. Even with no marker,
  a launch never shows the cache before a live `mobile.session` read verifies the enrollment and
  policy: if the marker and the purge both failed, the summaries on disk look like any other
  cache, so offline the phone shows nothing it cached.
- **OrreryPairing** parses the scanned or pasted payload (v1, https, unexpired, strict members),
  claims with a signature over `orrery-pairing-v1`, shows the code, polls `devices.pairStatus`,
  answers the confirmed challenge with a signature over `orrery-pairing-delivery-v1` and stores
  the credential. A claim whose answer was lost is followed by a poll, never a blind second claim.
  `CredentialRenewer` renews past half life with a signature over `orrery-mobile-renew-v1`.
  `CompanionLifecycle` decides Pairing or reading, and forgets the credential, the key and the
  cache when a session ends revoked or expired.
- **OrreryPush** (#475) reads a notification against the two templates the daemon sends
  (`MobilePushPayloadSchema` in `packages/protocol/src/mobile-push.ts`): every member one names
  with exactly its value or shape, other members ignored, nothing from it shown. iOS words the
  alert from `App/en.lproj/Localizable.strings`: `ATTENTION_WAITING`, the count (one or more, and
  the badge) as its `%@`, or the count-free `ATTENTION_FAILED` (no argument, badge 0) when a run
  failed and nothing waits. iOS applies no `.stringsdict` plural rules to a remote alert, so the
  words suit any count. A tap on either is untrusted: whatever its hint `h`, it opens Attention
  after at most one authenticated `mobile.attention` read (`SessionDriver.attentionAlertTapped`), and none when a read is due,
  in flight or under two seconds old. The hint is never sent, shown or logged. The badge is the
  daemon's `waiting` count from that read, and 0 when unpaired. `PushRegistrar` sends
  `mobile.pushRegister { token, environment, topic }` after pairing once alerts are allowed, on a
  new token, after renewal and at most daily otherwise, and `mobile.pushUnregister` before a new
  pairing replaces a working one; a revoked or expired enrollment is only forgotten. The
  environment comes from the signed `aps-environment` in the embedded profile (`development` is
  `sandbox`, `production` is `production`; no profile is the App Store, or the simulator's
  sandbox). The app explains alerts once and then asks for ordinary authorization, never
  provisional, since a quiet alert is easy to miss while a run waits. The `ORRERY_ATTENTION`
  category has no actions.
- **FixtureDataSource** (in OrreryUI) decodes `packets.json` through `MobileWire.parsePacket`,
  refuses a packet for another enrollment, and plays each entry of `local.json` (connected,
  offline, reconnecting, offline-empty, revoked, unavailable) as the snapshot a phone would hold.

The fixtures are never copied. The Swift tests find `packages/protocol/fixtures/mobile-v1/` from
their own file location, and `project.yml` adds `packets.json` and `local.json` to the app bundle
by relative path, so a fixture change reaches the TypeScript suite, the Swift suite and the app
at once.

## The app

The `.xcodeproj` is generated and never checked in. On a Mac with Xcode 16.4 or later and
[XcodeGen](https://github.com/yonaskolb/XcodeGen):

```sh
cd apps/ios
xcodegen generate
open OrreryCompanion.xcodeproj
```

Launch arguments open a screen with a connection fixture, which is how the UI tests reach each
screen:

```
-orrery-screen attention|approval|runs|run-detail|artifact|connection
-orrery-connection connected|offline|reconnecting|offline-empty|revoked|unavailable
-orrery-request-notifications    ask for alerts at launch (the simulator push test)
```

Signing is off in `project.yml`; the simulator needs none. `App/OrreryCompanion.entitlements`
grants `aps-environment` `development` for a signed debug build; with signing off it is not
applied, so the simulator gets no device token, but `xcrun simctl push` still delivers alerts. The bundle id
`com.schadewitz.orrery.companion` is a placeholder until the app record exists.

## Testing

On Linux, with Docker and nothing else installed:

```sh
docker run --rm -v "$PWD":/w -w /w/apps/ios/OrreryKit swift:6.0 swift test
```

Run it from the repository root: the tests read fixtures outside the package directory, so
mount the whole checkout. This builds every target but compiles none of the SwiftUI code, which
is behind `#if canImport(SwiftUI)`; the screen models are tested here all the same. Nor does it
compile the Keychain, Secure Enclave and URLSessionWebSocketTask code (`canImport(Security)`,
`canImport(CryptoKit)`, `!canImport(FoundationNetworking)`), or the UserNotifications bridge and
the app shell (`OrreryPush/SystemAlertPlatform.swift`, `App/`): the logic around them runs against
in-memory doubles and stubs, and the signatures are checked against the daemon's vectors.

To regenerate the pairing vectors, with the pairing and renewal sources of the daemon in the
checkout: `pnpm exec tsx apps/ios/OrreryKit/Tests/Vectors/generate-pairing-vectors.ts`. CI does the
same in `.github/workflows/ios-kit.yml`, on every pull request and push that touches `apps/ios/`
or the fixtures, with warnings as errors.

On macOS, `.github/workflows/ios-app.yml` (a `macos-15` hosted runner) installs a pinned
XcodeGen, generates the project and runs `xcodebuild test` on a pinned simulator with
`CODE_SIGNING_ALLOWED=NO`:

- `OrreryCompanionTests`: the bundled fixtures decode; every connection fixture and every
  screen resolves.
- `OrreryCompanionUITests`: each screen at the default text size and at the largest
  accessibility size, with `performAccessibilityAudit()` and a screenshot attachment each;
  every connection fixture on Attention; no screen offers to act. The largest size runs every
  audit check. The default size runs every check but Dynamic Type: that check enlarges text in
  place and reports any text the larger layout pushes under the tab bar as unsupported, so it
  is proven by the largest-size launch instead.
- Then the attention alerts: a second step boots the same simulator and, for each of
  `Push/attention-waiting.apns` and `Push/attention-failed.apns`, sends it with
  `xcrun simctl push` every two seconds and runs its one `PushNotificationTests` case alone
  (skipped elsewhere), requiring that it ran and passed. The waiting alert reads
  "Waiting in Orrery: 3", the failure alert "A run failed in Orrery"; neither shows its key or
  hint, and a tap on either opens Attention from Runs.

Run that workflow by hand with `record` checked to export every screenshot from the result
bundle and upload them as the `ios-snapshots-…` artifact. The screenshots are references for
review; nothing compares against them yet. They are tied to the pinned Xcode and simulator in
the workflow's `env`, so bump both together and record again.

Locally, with Xcode 16 or later: `cd apps/ios/OrreryKit && swift test`, or generate the project
and run the "Orrery Companion" scheme's tests.

## What comes next

1. A device run against a paired daemon, and Pairing in the simulator tests' screen audit.
2. The signed TestFlight workflow, and a device check that a registered token receives an alert
   from a daemon provider.
