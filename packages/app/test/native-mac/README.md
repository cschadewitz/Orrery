# Native Mac acceptance

Scripted use of the **installed** `/Applications/Orrery.app` on an Apple Silicon Mac (#388, #1838).
`packaged-app.spec.ts` is one story over one fresh profile, project and app workspace:

| Step | What it asserts |
|---|---|
| A fresh install | The window is on screen as macOS's window server lists it. The app runs as arm64, not translated, packaged, at the version it was built from, with no `ORRERY_*` variable. First-run setup connects the bundled daemon: one process, a child of this app, run by this bundle, serving the chosen workspace. A request without a credential gets a 401. The harmless sample succeeds. |
| Settings and reopen | An agent and three workflows are added in Settings (Edit YAML, Validate and review, Save and apply). After quit and reopen the app reconnects by itself and lists them. |
| An agent's files (#1838) | `file-agent.mjs` writes only by asking Orrery. A new file in a folder that exists is recorded `io: bound`, so the app handed `owned_fs.node` to its daemon and the daemon used it. A new file whose folder must be made first is recorded `compatibility`. Both are on disk, and the step's deliverable is read back as an artifact. |
| A gate and a failure | A run waits on its gate in Attention, is answered there and succeeds. A failed run is listed there. |
| Opened as Finder does | LaunchServices starts the bundle with nothing attached to it. Its window is on screen, and its daemon serves the same workspace with the earlier runs. |

Every step ends with the quit request the Dock sends, and fails if the app, a helper or the daemon
is still running 30 s later.

`shared-first-run-port.spec.ts` starts the app in a workspace whose first-run port is the first of its
own update ports (#2698), and in one where they differ. In both, setup connects, the daemon holds the
first-run lock as its recorded writer and one other update port, the sample succeeds, and a reopen
finds the same run and the same first-run records. About 1 workspace in 40,000 is like the first, by
the arithmetic of how ports are chosen, so the spec searches for such a folder name.

Every launch gets the minimal environment of
[`tools/packaged-mac/launch-environment.js`](../../../../tools/packaged-mac/README.md): the
account's home, a temp folder, the system `PATH` and a locale. The agent is a script run by the
Node that runs the tests, because an agent is the person's own program. Nothing else comes from the
checkout.

## Run it

`.github/workflows/mac-app.yml` runs it on `macos-15` every night, on demand, and on a pull request
that changes these specs or that workflow. Only five macOS jobs run at once, so it is not on every
pull request. On a Mac of your own:

```sh
pnpm install && pnpm run build && pnpm --filter @orrery/app run build:daemon
node packages/app/scripts/diagnostics-native-package.js --arch arm64 --headers "$(dirname "$(dirname "$(command -v node)")")"
pnpm --filter @orrery/app exec electron-builder --mac dmg --arm64 --publish never
# open the DMG, copy Orrery.app to Applications, quit any running Orrery, then
pnpm run app:mac-native
```

`ORRERY_NATIVE_APP` points it at another copy of `Orrery.app`. It uses a throwaway profile, but the
account's own Keychain, where the app keeps its `Orrery Safe Storage` key.

### With the Rust daemon

With `ORRERY_DAEMON_IMPL=rust` and `ORRERY_INCUBATING=rust-daemon` (incubating, #2519) the app gets those two
variables, and `ORRERY_DAEMON_BIN` if it is set, and nothing else of the caller's. The bundled daemon must then have
become the Rust one, under this app and with the same process id; every other assertion stays as it is.
`node packages/app/scripts/build-daemon.js --rust-daemon <program>` puts the program into the app, and
`rust/conformance/run.mjs run --bin <program> packages/app/test/native-mac/packaged-app.spec.ts` runs the suite with
it, as the job `desktop` of `rust-daemon.yml` does.

## Not covered

- **The release artifact.** This is a build of the ref under test and it is **unsigned**. Signing,
  notarization, stapling and the exact published bytes stay with #602.
- **Gatekeeper.** The app is copied from a DMG made on the same machine, so it has no quarantine
  mark and macOS never asks about it. A person who downloads an unsigned build is stopped.
- Permission prompts (TCC), VoiceOver and other accessibility, sleep, more than one display, and
  other physical checks (#390).
- Intel Macs, macOS versions other than the runner's, and a real agent with an account.
- **Updates.** They are switched off in the app (`activationAllowed` in `src/main/index.ts`). Before
  that changes, a packaged update and a rollback must pass in a workspace whose first-run port is one
  of its update ports (#2698).
- The folder chooser is answered in the main process: macOS's panel is macOS's to test.
