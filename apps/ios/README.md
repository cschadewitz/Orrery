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
  VERSION                      the version TestFlight shows (MARKETING_VERSION of an upload)
  ExportOptions.plist          how ios-testflight.yml exports: upload, internal testing only
  App/                         the app shell: picks a data source, hands snapshots to OrreryUI
  AppTests/                    unit tests hosted in the app (bundled fixtures, launch routing)
  AppUITests/                  XCUITest: every screen, two text sizes, accessibility audit
  OrreryKit/
    Package.swift              swift-tools-version 6.0; iOS 18, macOS 15; builds on Linux
    Sources/OrreryWire/        Codable models mirroring mobile.ts, and the strict decoder
    Sources/OrrerySession/     pure reducer: generations, tickets, watermarks, cache policy
    Sources/OrreryVault/       Keychain, Secure Enclave key, protected summary cache, proof bytes
    Sources/OrreryTransport/   JSON-RPC over URLSession, /socket and mobile.watch, SessionDriver
    Sources/OrreryPairing/     scanned payload, claim, code, delivery proof, renewal, lifecycle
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

Signing is off in `project.yml`; the simulator needs none. Only the TestFlight workflow signs
([TestFlight](#testflight)). The bundle id is `com.schadewitz.orrery.companion`.

## Testing

On Linux, with Docker and nothing else installed:

```sh
docker run --rm -v "$PWD":/w -w /w/apps/ios/OrreryKit swift:6.0 swift test
```

Run it from the repository root: the tests read fixtures outside the package directory, so
mount the whole checkout. This builds every target but compiles none of the SwiftUI code, which
is behind `#if canImport(SwiftUI)`; the screen models are tested here all the same. Nor does it
compile the Keychain, Secure Enclave and URLSessionWebSocketTask code (`canImport(Security)`,
`canImport(CryptoKit)`, `!canImport(FoundationNetworking)`): the logic around them runs against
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

Run that workflow by hand with `record` checked to export every screenshot from the result
bundle and upload them as the `ios-snapshots-…` artifact. The screenshots are references for
review; nothing compares against them yet. They are tied to the pinned Xcode and simulator in
the workflow's `env`, so bump both together and record again.

Locally, with Xcode 16 or later: `cd apps/ios/OrreryKit && swift test`, or generate the project
and run the "Orrery Companion" scheme's tests.

## TestFlight

`.github/workflows/ios-testflight.yml` (#477) archives the app on a `macos-15` hosted runner and
uploads it to TestFlight. It runs on every push to `main` or `feature/mobile-companion` that
touches `apps/ios/`, on the 3rd of each month (a TestFlight build expires 90 days after upload)
and by hand. No run needs a person, and the workflow has no approval step.

Signing is cloud-managed. `xcodebuild archive -allowProvisioningUpdates` with the App Store
Connect API key lets Xcode create and renew the certificates and profiles itself, so the
repository holds no certificate and no provisioning profile. `xcodebuild -exportArchive` with
[`ExportOptions.plist`](ExportOptions.plist) (`method` app-store-connect, `destination` upload)
re-signs for distribution and uploads in one step. The key is written to the runner's temporary
directory with mode 0600 and deleted when the job ends, whatever the outcome.

- **Version.** `MARKETING_VERSION` is the content of [`VERSION`](VERSION). Raise it there and
  in `project.yml` together.
- **Build number.** `CURRENT_PROJECT_VERSION` is `<run number>.<run attempt>` of the workflow,
  so it rises with every run and re-run. Renaming the workflow file restarts the run number;
  raise `VERSION` in the same change.
- **Push environment.** `App/OrreryCompanion.entitlements` says `aps-environment` development,
  which is what the archive's development profile allows. The App Store export re-signs with
  `production`; the workflow reads Xcode's distribution summary afterwards and warns if not.
- **Export compliance.** `ITSAppUsesNonExemptEncryption` is `false` in `App/Info.plist`, so a
  build needs no answer in App Store Connect before testers get it.
- **Internal only.** `testFlightInternalTestingOnly` in `ExportOptions.plist` makes App Store
  Connect refuse the build for external testers and for App Store review.
- **Skips.** Until all four secrets exist, or on a ref without `apps/ios/project.yml`, the run
  prints a "TestFlight upload skipped" notice and ends green.

The schedule and the manual trigger exist only once the workflow file is on `main`. Before
that, pushes to `feature/mobile-companion` are what start it. The monthly run builds
`feature/mobile-companion` while that branch exists and `main` afterwards.

### One-time owner steps

Each is done once. Nothing recurs per build.

1. **Team.** Apple Developer Program membership for the team in
   [docs/RELEASING.md](../../docs/RELEASING.md#signing-and-notarisation), with its current
   agreements accepted in App Store Connect.
2. **App record.** In App Store Connect, Apps > New App: platform iOS, bundle id
   `com.schadewitz.orrery.companion` (register it under Certificates, Identifiers & Profiles
   first if the list does not offer it; turn Push Notifications on), any SKU, primary language
   English. The API cannot create an app record.
3. **API key.** Users and Access > Integrations > App Store Connect API > Team Keys: generate
   a key with the **Admin** role and download the `.p8` (offered once). Cloud-managed signing
   needs Admin; an individual key or a lower role cannot create the distribution certificate.
4. **GitHub environment.** Settings > Environments > New environment `ios-testflight`.
   Deployment branches: selected branches, `main` and `feature/mobile-companion`. No required
   reviewers and no wait timer. Add four environment secrets:

   | Secret | Value |
   | --- | --- |
   | `APPLE_TEAM_ID` | the ten-character team id |
   | `APPLE_API_KEY_ID` | the key id shown beside the key |
   | `APPLE_API_ISSUER` | the issuer id shown above the list of keys |
   | `APPLE_API_KEY` | the whole `.p8` file as text (base64 of it also works) |

5. **Internal testers.** In the app's TestFlight tab, create an internal group, add the testers
   (they must be users of the App Store Connect team) and turn on automatic distribution, so
   every processed build reaches them without a click. Add no external group.
6. **A device, if the first archive asks for one.** Xcode builds a development profile for the
   archive, and Apple may refuse to create one for a team with no registered device ("no
   devices from which to generate a provisioning profile"). Registering the pilot iPhone under
   Certificates, Identifiers & Profiles > Devices settles it for good.

### If the export cannot upload

The fallback is to export a file and send it with `altool`: change `destination` to `export` in
`ExportOptions.plist`, then

```sh
mkdir -p ~/.appstoreconnect/private_keys
cp AuthKey.p8 ~/.appstoreconnect/private_keys/AuthKey_<key id>.p8
xcrun altool --upload-app --type ios -f "export/Orrery Companion.ipa" \
  --apiKey <key id> --apiIssuer <issuer id>
```

`notarytool` is for Developer ID software on the Mac and has no part in an iOS upload.

### Not yet run

The workflow was written and linted on Linux (`actionlint`) and has never run on a Mac: the
first run with the secrets in place is its first test. It builds with Xcode 26.3, because App
Store Connect accepts only the current SDK, while `ios-app.yml` tests on Xcode 16.4.

## What comes next

1. A device run against a paired daemon, and Pairing in the simulator tests' screen audit.
2. Push registration and hint routing.
