# Orrery for iPhone

The mobile companion's native code (#473, incubating flag `mobile-companion`): the Swift package
`OrreryKit` and a thin app shell, "Orrery Companion", defined for XcodeGen. The app reads the
mobile read contract in [`packages/protocol/src/mobile.ts`](../../packages/protocol/src/mobile.ts)
and acts on nothing: every screen says "View only. Use Orrery on your desktop to act."

Until the transport lands, the app's only data source is the shared fixtures, labelled
"Synthetic preview" on every screen.

`apps/` is outside the pnpm workspace globs, so nothing here affects `pnpm install`, the
TypeScript build or the Node CI.

## Layout

```
apps/ios/
  project.yml                  XcodeGen: the app, its unit tests and its UI tests (iOS 18)
  App/                         the app shell: picks a data source, hands snapshots to OrreryUI
  AppTests/                    unit tests hosted in the app (bundled fixtures, launch routing)
  AppUITests/                  XCUITest: every screen, two text sizes, accessibility audit
  OrreryKit/
    Package.swift              swift-tools-version 6.0; iOS 18, macOS 15; builds on Linux
    Sources/OrreryWire/        Codable models mirroring mobile.ts, and the strict decoder
    Sources/OrrerySession/     pure reducer: generations, tickets, watermarks, cache policy
    Sources/OrreryDesign/      Tokens.swift (GENERATED) and its SwiftUI face
    Sources/OrreryUI/Model/    what each screen may show, and its words; Foundation only
    Sources/OrreryUI/Views/    the SwiftUI screens, behind #if canImport(SwiftUI)
    Tests/Fixtures/            test support: reads the shared fixtures by relative path
    Tests/OrreryWireTests/     every packet, every case in cases.json, the byte-level rules
    Tests/OrrerySessionTests/  every scenario in scenarios.json, the cache policy
    Tests/OrreryDesignTests/   the generated tokens: eight statuses, glyph and word, both themes
    Tests/OrreryUIModelTests/  the screen models over every connection fixture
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
```

Signing is off in `project.yml`; the simulator needs none. The bundle id
`com.schadewitz.orrery.companion` is a placeholder until the app record exists.

## Testing

On Linux, with Docker and nothing else installed:

```sh
docker run --rm -v "$PWD":/w -w /w/apps/ios/OrreryKit swift:6.0 swift test
```

Run it from the repository root: the tests read fixtures outside the package directory, so
mount the whole checkout. This builds every target but compiles none of the SwiftUI code, which
is behind `#if canImport(SwiftUI)`; the screen models are tested here all the same. CI does the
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

Run that workflow by hand with `record` checked to export every screenshot from the result
bundle and upload them as the `ios-snapshots-…` artifact. The screenshots are references for
review; nothing compares against them yet. They are tied to the pinned Xcode and simulator in
the workflow's `env`, so bump both together and record again.

Locally, with Xcode 16 or later: `cd apps/ios/OrreryKit && swift test`, or generate the project
and run the "Orrery Companion" scheme's tests.

## What comes next

1. `OrreryTransport` (URLSession RPC and WebSocket) and `OrreryVault` (Keychain, Secure
   Enclave), then pairing; the transport replaces the fixture data source in `App/`.
2. Push registration and hint routing; then the signed TestFlight workflow.
