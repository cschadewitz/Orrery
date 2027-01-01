# Orrery for iPhone

The mobile companion's native code (#473, experimental flag `mobile-companion`): the Swift package
`OrreryKit` and a thin app shell, "Orrery Companion", defined for XcodeGen. The app reads the
mobile read contract in [`packages/protocol/src/mobile.ts`](../../packages/protocol/src/mobile.ts)
and, once the owner allows it (#476), cancels a run through the command contract in the same
file, and answers a phone gate (protocol 2.172) with Continue or Stop the run. Every other gate
answer stays on the desktop (below).
A phone the owner left view only says "View only. Allow commands for this phone in Orrery on your
desktop", and a phone paired before commands existed says to pair again. Nothing else acts: a
notification tap only opens Attention. See [Commands](#commands).

The daemon side is experimental: the owner turns it on with `experimental: { mobile-companion: true }`
in the daemon's `orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=mobile-companion`). The app pairs
with a daemon over the tailnet and reads it live (`LiveCompanionView`). It reaches the daemon over
HTTPS through the daemon's tailnet ingress (`orrery serve --tailnet-ingress`, behind
`tailscale serve`), which needs the experimental `tailnet-https` flag too; see
[daemon security](../../docs/daemon-security.md#tailnet-ingress-behind-tailscale-serve-linux). The shared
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
  WatchApp/                    the Watch app's shell, embedded in the iPhone app (watchOS 10)
  WatchUITests/                XCUITest: every Watch board, two text sizes, accessibility audit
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
    Sources/OrreryWatch/       the Watch app: what the phone sends it, what it shows, its views
    Sources/OrreryUI/Model/    what each screen may show, and its words; Foundation only
    Sources/OrreryUI/Views/    the SwiftUI screens, behind #if canImport(SwiftUI)
    Tests/Fixtures/            test support: reads the shared fixtures by relative path
    Tests/OrreryWireTests/     every packet, every case in cases.json, the byte-level rules
    Tests/OrrerySessionTests/  every scenario in scenarios.json, the cache policy
    Tests/OrreryDesignTests/   the generated tokens: eight statuses, glyph and word, both themes
    Tests/OrreryUIModelTests/  the screen models over every connection fixture, live snapshots
    Tests/OrreryVaultTests/    SHA-256, pairing code and proof bytes against the daemon's vectors, the file cache
    Tests/OrreryTransportTests/ stubbed RPC and socket: errors, origin, watch, cache, revocation
    Tests/OrreryPairingTests/  payload, claim, code, delivery and renewal against a stub daemon
    Tests/OrreryPushTests/     the alert template, environment, register and unregister, re-pairing races, strings
    Tests/OrreryWatchTests/    the Watch payloads and board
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
  cache when a session ends revoked or expired, with every file it fetched.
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
their own file location, and `project.yml` adds `packets.json`, `local.json`, `commands.json` and
`files.json` to the app bundle by relative path, so a fixture change reaches the TypeScript suite, the Swift suite and the app
at once.

## Commands

Commands are experimental (`mobile-companion`, protocol 2.124) and need the session to list the
`commands` capability with policy mode `commands`; the daemon refuses them to a read-only
enrollment regardless.

- **The confirmation key.** At pairing the phone makes a second Secure Enclave P-256 key,
  distinct from the device key, with `.userPresence` access control and
  `kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly`. Its SPKI DER (base64) goes in
  `devices.pairClaim` as `confirmKey`, and the claim's proof covers it (the `confirm-key` line).
  It is stored and forgotten with the enrollment. A phone that cannot make one pairs without it
  and stays view only; a phone paired before #476 must pair again to cancel.
- **The flow.** `mobile.catalog`, then `mobile.commandPrepare` for the run as the phone shows
  it. The daemon's presentation (consequence, nonce, revision) fills a confirm sheet with the
  host and the run; the consequence is worded on the phone from its key. Confirming signs
  `orrery-mobile-command-v1` over the exact command with the confirmation key, which asks for Face
  ID or the passcode each time.
- **The pending command.** `CommandRunner` stores the signed command (`commandId`, intent, nonce,
  signature, revision) in the Keychain before it sends `mobile.commandSubmit`. A lost answer is
  looked up with `mobile.commandGet`; while the nonce lives and the daemon has no record, the same
  id and signature are sent again, never a new id. After a relaunch or a reconnect the phone only
  looks up; sending again needs a tap. A command the daemon has not settled is shown as in
  progress or unknown, and refusals are worded plainly.
- **Gate answers stay on the desktop, except phone gates.** A gate's question, option ids and
  option labels are its workflow author's text, and an id such as `approve` or `yes` says nothing
  about what the option does there, so the phone could not show the decision the desktop shows.
  The exception is a gate its workflow marks `phone: continue-or-stop` (protocol 2.172,
  [docs/WORKFLOWS.md](../../docs/WORKFLOWS.md#phone-gates-phone-continue-or-stop)): the daemon
  verified from the run's pinned graph that one option continues and the other stops the run, and
  sends the attention item a `phoneGate` marker with ids only (workflow id, the gate's step name,
  the two option ids). The approval screen then shows Orrery's own sentence, "Let <workflow>
  continue past <step>?", with **Continue** and **Stop the run**; the confirm sheet repeats the
  sentence, words the consequence from `ANSWER_CONTINUE` or `ANSWER_STOP` and the ids, and asks
  for Face ID or the passcode. A confirmed answer is recorded; it takes effect when the run is
  resumed in Orrery on the desktop. Nothing the author wrote (question, labels, prompt) reaches the
  phone. The app finds phone gates by presence alone, never by protocol version: an item or a
  presentation without `phoneGate`, or with a shape this build does not know, is answered on the
  desktop. For every other gate the approval screen sends no answer preparation and says "Answer
  this one in Orrery on your desktop.", and the daemon refuses its answer anyway (`not-available`,
  no option ids, no nonce). Cancel is unchanged.

## The Watch app

View only (#2480), and fed by the iPhone alone: the daemon is reachable only over the tailnet,
which a Watch cannot join. The Watch holds no credential, no key and no push address, and
`OrreryWatch` depends on nothing that could read a daemon.

- **What is kept on the Watch.** The phone sends a `WatchSummary` as the WatchConnectivity
  application context, which watchOS stores until the next one replaces it: a state, the daemon's
  waiting count and the time of that read. Never a title, a summary, an id or a host. The Watch
  shows a count for 15 minutes, the phone cache's limit.
- **What is memory only.** The rows, at most ten that wait and ten runs, come only in the answer to
  a refresh. They keep the age of the read that supplied them, and say so under a newer count. They
  are dropped when the app leaves the front, the count changes or access ends, and an answer
  that was read before any of these does not bring them back.
- **A refresh** is the only message the Watch can send, when it comes to the front or on Refresh.
  `App/WatchBridge.swift` refuses anything else. iOS may start or wake the iPhone app in the
  background for it; `SessionDriver.readOnce` then does one pass of the ordinary reads, with no
  socket, no renewal and no command, and the phone answers within 20 seconds.
- **A locked iPhone.** The credential is readable only while the phone is unlocked. An app still in
  memory can answer; one iOS has to start cannot, and the Watch says to unlock the iPhone.
  `CompanionLifecycle` reports `locked` and forgets nothing.
- **When access ends**, the phone replaces the summary the next time the two connect, and the 15
  minutes bound it until then.

The simulator tests open a synthetic board with `-orrery-watch
waiting|clear|unpaired|expired|unreachable|locked`. The link itself needs a paired iPhone and
Watch and is not covered by them.

## Files

The pictures and files of a run (#2548, protocol 2.198) need both incubating flags,
`mobile-companion` and `remote-files`. The daemon then lists `files` in the session, and `fileBodies`
as well when the owner allows this phone artifact bodies. Without `files` nothing here is asked for.

- **Where they are.** Run detail lists a file under the step that made it, and an approval lists the
  files it is about, by name, kind and size. A page of runs names no files, so `SessionDriver` reads
  an opened run on its own (`mobile.run`). A phone without `fileBodies` stops there: its file screen is
  a card, and nothing is asked for.
- **Fetching.** `FileFetcher` describes the file (`mobile.fileStat`) each time it is opened, also when
  it is on the phone already, then asks for one piece of at most 256 KiB after another. It checks that
  each piece is the one it asked for, and SHA-256 of the whole file before a viewer gets it. Leaving
  the screen, or the app going to the background, cancels the request; the part stays and the next
  fetch goes on from it. A file that changed is described again once and fetched as it is now.
- **Asked again.** When the app comes back to the front, the list names the file otherwise, or the
  session's rights, policy revision or daemon change, the preview and its share button go at once and
  come back only after the daemon has answered again (`FileStage`).
- **Mobile data.** More than 5 MiB still to fetch on mobile data, a personal hotspot or in Low Data
  Mode waits for a tap on a button that says the size. The network is looked at before every piece, so
  at most one piece is under way when it changes. Until iOS has said what the network is, it counts as
  one that costs.
- **On the phone.** `FileCache` keeps files in `Library/Caches/OrreryCompanion/files`, in one folder
  for the one enrollment, named by content hash, with complete file protection and excluded from
  backup. 200 MiB at most: the files opened longest ago go first, and a file is not fetched when no
  room can be made for it. Everything is removed when the phone is revoked, expires, pairs anew or is
  answered by another identity, when a session stops listing `fileBodies`, and at a launch without a
  credential. A fetch holds a lease on the cache from before it asks about the file, so one that
  began or waited before that moment can store nothing and is given no file afterwards, also when the
  same phone pairs again. If removing fails, the next of these tries again.
- **Previews.** Pictures (PNG, JPEG, GIF, WebP, AVIF) in Quick Look, MP3, M4A, WAV and MP4 in AVKit,
  PDF in PDFKit, chosen by the type the daemon checked and never by the name. Each viewer gets a local
  file. Links in a document open nothing. Anything else is a card. VoiceOver calls a preview by the
  file's name and kind (`FileModel.previewLabel`).
- **Sharing.** The share sheet is on a screen that shows a file, so only where the owner allows
  bodies. What is shared leaves the app: nothing here can take it back.
- **While the phone is locked** complete protection makes these files unreadable, so nothing plays
  then and a fetch ends.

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
-orrery-commands on|read-only|no-key   the command fixtures: allowed, view only, or paired without a confirmation key
-orrery-files on|names-only      the file fixtures: contents allowed, or names only
-orrery-phone-gate               Attention leads with a phone gate (phone-gates.json, protocol 2.172)
```

With `-orrery-commands on` the approval screen says to answer the gate on the desktop and run
detail offers Cancel run; confirming plays `commands.json` (no Face ID, no daemon) and shows its
receipt. With `-orrery-phone-gate` as well, the approval screen is a phone gate's, with Continue
and Stop the run, and confirming plays `phone-gates.json`. The UI tests open the approval screen,
the confirm sheets and the outcome at two text sizes, run the accessibility audit on them, and
check that a view-only phone says how to allow commands.

### Pairing

Without a stored credential the app opens Pairing. On the desktop, Settings › Devices › Pair a
phone shows the pairing payload as a QR code, until the payload expires. The payload is JSON
text, never a URL. On the phone, **Scan pairing code** opens VisionKit's
`DataScannerViewController` for QR codes only; the first code it reads goes, as text, through
the same `PairingPayload.parse` as text pasted under **Or paste the pairing text**, so anything
else is refused with "This is not an Orrery pairing code." and nothing in it is opened.

The camera is asked for (`NSCameraUsageDescription`) only when the person first taps Scan. Where
the scanner cannot open, the button stays on the screen, disabled, with the reason under it
(`ScannerAccess` in `PairingScreenModel.swift`): the camera was not allowed (turn it on in
Settings), or there is no camera scanner here, as in the simulator. Pasting works in every case.
The permission is read again each time the app comes back to the foreground.

Signing is off in `project.yml`; the simulator needs none. `App/OrreryCompanion.entitlements`
grants `aps-environment` `development` for a signed debug build; with signing off it is not
applied, so the simulator gets no device token, but `xcrun simctl push` still delivers alerts.
Only the TestFlight workflow signs ([TestFlight](#testflight)). The bundle id is
`com.schadewitz.orrery.companion`.

## Testing

On Linux, with Docker and nothing else installed:

```sh
docker run --rm -v "$PWD":/w -w /w/apps/ios/OrreryKit swift:6.0 swift test
```

Run it from the repository root: the tests read fixtures outside the package directory, so
mount the whole checkout. This builds every target but compiles none of the SwiftUI code, which
is behind `#if canImport(SwiftUI)`; the screen models are tested here all the same. Nor does it
compile the Keychain, Secure Enclave, network cost and URLSessionWebSocketTask code
(`canImport(Security)`, `canImport(CryptoKit)`, `canImport(Network)`,
`!canImport(FoundationNetworking)`), or the UserNotifications bridge and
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
  every connection fixture on Attention; no screen offers to act; the preview of a file is named for
  VoiceOver, and a phone with names only sees a card. The largest size runs every
  audit check, Dynamic Type first and by itself: it resizes the text while it runs, and contrast
  measured at the same time failed on text that was moving. The default size runs every check but Dynamic Type: that check enlarges text in
  place and reports any text the larger layout pushes under the tab bar as unsupported, so it
  is proven by the largest-size launch instead. `PairingScreenTests` opens the live app with no
  credential and checks that Scan pairing code is there, disabled with its reason (the simulator
  has no camera scanner), and that pasting is offered.
- Then the attention alerts: a second step boots the same simulator and, for each of
  `Push/attention-waiting.apns` and `Push/attention-failed.apns`, sends it with
  `xcrun simctl push` every two seconds and runs its one `PushNotificationTests` case alone
  (skipped elsewhere), requiring that it ran and passed. The waiting alert reads
  "Waiting in Orrery: 3", the failure alert "A run failed in Orrery"; neither shows its key or
  hint, and a tap on either opens Attention from Runs.

A second job runs `OrreryWatchUITests` on a Watch simulator: every synthetic board at both text
sizes with the audit, and that nothing offers to act.

Run that workflow by hand with `record` checked to export every screenshot from the result
bundle and upload them as the `ios-snapshots-…` artifact. The screenshots are references for
review; nothing compares against them yet. They are tied to the pinned Xcode and simulator in
the workflow's `env`, so bump both together and record again.

Locally, with Xcode 16 or later: `cd apps/ios/OrreryKit && swift test`, or generate the project
and run the "Orrery Companion" scheme's tests.

## TestFlight

`.github/workflows/ios-testflight.yml` (#477) has two jobs, so the macOS build is proven before
any Apple key exists and nothing is signed or sent until that proof passes.

- **`validate`** needs no secret and no environment. On every pull request and push that
  touches `apps/ios/` (branches `main`, `feature/**`, and `claude/mobile-**` pull requests) it
  builds an unsigned Release archive on `macos-15` with Xcode 16.4 (the `ios-app.yml`
  toolchain) and with the upload's Xcode, then runs
  [`scripts/archive-check.py`](scripts/archive-check.py) on it. The check fails the job on any
  mismatch and its report is uploaded as the `ios-archive-check-unsigned-*` artifacts.
- **`upload`** needs `validate` and runs in the `ios-testflight` environment, only when the
  ref is `refs/heads/main`, and only for a manual run from `main` or for a push to `main` while
  the repository variable `IOS_TESTFLIGHT_AUTO_UPLOAD` is `true`. Pull requests, feature
  branches and other refs never upload, and there is no schedule.

**The upload gate is one variable.** Settings > Secrets and variables > Actions > Variables:

| `IOS_TESTFLIGHT_AUTO_UPLOAD` | A push to `main` | Actions > iOS TestFlight > Run workflow on `main` |
| --- | --- | --- |
| unset (default) or anything but `true` | validates, does not upload | validates, then uploads |
| `true` | validates, then uploads | validates, then uploads |

**One immutable commit.** `validate` checks out `github.sha` and records it. `upload` checks
out that recorded SHA, and fails unless it equals both the validated SHA and the run's
`github.sha`; it never resolves `main` again, so a later push cannot slip in between the check
and the upload. A re-run builds the same commit.

**Checked before upload.** `upload` archives the commit signed, then runs the same archive
check twice: on the signed archive, and on the `.ipa` that `xcodebuild -exportArchive` writes
with [`ExportOptions.plist`](ExportOptions.plist) (`destination` export, so the export itself
sends nothing). Only that checked `.ipa` is uploaded, with `xcrun altool --upload-app`. The
check covers:

- bundle id `com.schadewitz.orrery.companion`, `CFBundleShortVersionString` equal to
  [`VERSION`](VERSION), and `CFBundleVersion` equal to this run's build number, in the app and
  in the archive's own Info.plist;
- the Info.plist keys: package type, display name, `ITSAppUsesNonExemptEncryption` false,
  iPhone only, iOS 18.0; privacy prompts limited to `NSCameraUsageDescription` and `NSFaceIDUsageDescription` (each with text); no
  `UIBackgroundModes`, file sharing or arbitrary loads; no unresolved `$(...)`;
- the one Watch app, held to its own bundle id, the same version and build, its Info.plist keys and
  no capability; no app extension or app clip in the bundle; no provisioning profile in the
  unsigned archive, one in the signed builds;
- entitlements: `aps-environment` and no other capability. Unsigned, the file the target names
  (`CODE_SIGN_ENTITLEMENTS`, read from the build settings) says `development` and holds no
  signing key. Signed, `codesign` must verify, `application-identifier` and the team id must be
  the team's, `aps-environment` is `development` with `get-task-allow` true in the archive, and
  `production` with `get-task-allow` false in the export.

A new capability or privacy prompt fails the check until it is added to the lists at the top
of `archive-check.py`, in the same change. The report names the team as `<team>`, because
artifacts are not masked.

Signing is cloud-managed. `xcodebuild archive -allowProvisioningUpdates` with the App Store
Connect API key lets Xcode create and renew the certificates and profiles itself, so the
repository holds no certificate and no provisioning profile. The key is written to the
runner's temporary directory with mode 0600 and deleted when the job ends, whatever the
outcome.

- **Version.** `MARKETING_VERSION` is the content of [`VERSION`](VERSION). Raise it there and
  in `project.yml` together.
- **Build number.** `CURRENT_PROJECT_VERSION` is `<run number>.<run attempt>` of the workflow,
  the same in both jobs of a run, so it rises with every run and re-run. Renaming the workflow
  file restarts the run number; raise `VERSION` in the same change.
- **Export compliance.** `ITSAppUsesNonExemptEncryption` is `false` in `App/Info.plist`, so a
  build needs no answer in App Store Connect before testers get it.
- **Internal only.** `testFlightInternalTestingOnly` in `ExportOptions.plist` makes App Store
  Connect refuse the build for external testers and for App Store review.
- **Skips.** Until all four secrets exist, `upload` prints a "TestFlight upload skipped" notice
  and ends green; `validate` still runs.

The manual trigger exists only once the workflow file is on `main`.

### Minimum Apple role

From Apple's [role permissions table](https://developer.apple.com/help/account/manage-your-team/roles/)
(Apps section, and Certificates, Identifiers & Profiles):

| Permission | Admin | App Manager | Developer |
| --- | --- | --- | --- |
| Upload builds | yes | only with Access to Certificates, Identifiers & Profiles | only with that access |
| Manage internal TestFlight groups and add builds | yes | yes | yes |
| Manage TestFlight builds, external groups | yes | yes | read only |
| Create and revoke distribution certificates | yes | only with that access | no |
| Create and delete distribution provisioning profiles | yes | only with that access | no |
| Create other cloud-managed certificate types | yes | granted separately | granted separately |
| Generate API keys | yes | no | no |

For a person, App Manager with Access to Certificates, Identifiers & Profiles covers upload and
internal tester distribution, and Developer with that access covers upload plus internal
groups but not distribution certificates or profiles. A team API key has no such checkboxes:
it gets only its role's defaults. So an App Manager or Developer key cannot upload, and
`xcodebuild -exportArchive -allowProvisioningUpdates` with such a key fails with "Cloud
signing permission error" ([Apple Developer Forums 698117](https://developer.apple.com/forums/thread/698117)).

**The minimum key for this workflow is a team key with the Admin role.** It is the only role
whose key can create the cloud-managed signing assets, the distribution certificate and the
App Store profile, and upload. A lower role becomes possible only by giving up cloud-managed
signing: a distribution certificate and profile kept as further secrets, which this workflow
does not do.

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
   a key with the **Admin** role ([Minimum Apple role](#minimum-apple-role)) and download the
   `.p8` (offered once).
4. **GitHub environment.** Settings > Environments > New environment `ios-testflight`.
   Deployment branches: selected branches, `main` only. Add four environment secrets:

   | Secret | Value |
   | --- | --- |
   | `APPLE_TEAM_ID` | the ten-character team id |
   | `APPLE_API_KEY_ID` | the key id shown beside the key |
   | `APPLE_API_ISSUER` | the issuer id shown above the list of keys |
   | `APPLE_API_KEY` | the whole `.p8` file as text (base64 of it also works) |

   Required reviewers are optional: the gate above already limits uploads to `main`, and with
   `IOS_TESTFLIGHT_AUTO_UPLOAD` unset a person starts each upload by running the workflow.
5. **Upload mode.** Leave `IOS_TESTFLIGHT_AUTO_UPLOAD` unset to upload only by hand from
   `main`, or set it to `true` to upload every validated push to `main`.
6. **Internal testers.** In the app's TestFlight tab, create an internal group, add the testers
   (they must be users of the App Store Connect team) and turn on automatic distribution, so
   every processed build reaches them without a click. Add no external group.
7. **A device, if the first archive asks for one.** Xcode builds a development profile for the
   archive, and Apple may refuse to create one for a team with no registered device ("no
   devices from which to generate a provisioning profile"). Registering the pilot iPhone under
   Certificates, Identifiers & Profiles > Devices settles it for good.

`notarytool` is for Developer ID software on the Mac and has no part in an iOS upload.

### Not yet run

The workflow was written on Linux and has never run on a Mac. `validate` is the first macOS
proof and needs no key; the first signed run is the first test of signing and upload only.
`archive-check.py` is tested on Linux against synthetic archives
(`tools/test/ios-testflight.test.js`).

## What comes next

1. Pairing in the simulator tests' screen audit. The read-only device run against a paired daemon,
   alerts included, passed its phone cases under #477; the accessibility pass and a reinstall
   check on a device were not run.
2. A signed physical-device check of cancelling a run (#476, #477), and, as its own check, of
   recovery: a lost reply, a relaunch and a reconnect with a command pending, and of answering a
   phone gate Continue and Stop the run against a paired daemon (protocol 2.172).
3. A device check of a run's files: the viewers, the share sheet, the question on mobile data over the
   tailnet's VPN, and playback when the phone locks. None of it has run on an iPhone.
