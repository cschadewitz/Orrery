# Windows 11 restart check (#1768)

`.github/workflows/windows-restart.yml` proves, on a real Windows 11 PC and in the installed app,
that a first-run setup interrupted by a restart is recognized on the next start as an earlier
boot's session. It runs on pull requests that touch the first-run fence, recovery or the native
boundary, weekly, and by dispatch. GitHub-hosted runners only, no paid services.

## Why it exists

The first-run fence records a boot identity in every claim (`fenceBoot()` in
`packages/protocol/src/first-run-fence.ts`). After a restart, setup offers the unsettled attempt
as a previous boot's session only when the recorded `bootId` differs from the current one
(`previousBootAttempt()` in `packages/app/src/main/first-run/recovery.ts`). The unit tests supply a
fresh id for a "restart", so only a real restart can show what Windows reports. On Windows Server
2025 the boot environment GUID (`NtQuerySystemInformation` class 90) stayed the same across a real
restart while the `BootId` counter went from 4 to 5 (#947). The first run of this check showed the
same on Windows 11 Enterprise 26H2 (build 26300.9457): GUID `e0598738-…` before and after the
restart, `BootId` 5 to 6, so the interrupted session was not offered (R1, R2 and R4 failed). The
fence now names the boot by `BootId` and `MachineGuid` (`windowsFenceBootId()`). A claim recorded
by an earlier Windows build keeps the GUID; it is never offered as a previous boot's session, and
recovers on the fenced same-boot route with the authority `explicit-fence-boot-unknown`
(`legacyWindowsFenceBoot()`).

## The PC

`build-image.mjs` installs Windows 11 Enterprise Evaluation from Microsoft's evaluation ISO (URL
and SHA-256 pinned in the workflow) unattended, onto a PC as Windows 11 requires one: UEFI with
Secure Boot on (Ubuntu's OVMF with Microsoft's keys enrolled), a TPM 2.0 (swtpm), SMM and a GPT
disk (`vm.mjs`). No hardware check is bypassed, and the build refuses an image that does not
report Windows 11, Secure Boot and a TPM. Fast Startup and hibernation stay as Windows ships them;
Windows Update is off so it cannot restart the PC on its own schedule. `image/orrery-setup.ps1`
adds OpenSSH Server and a standard user, `orrery`. The PC is built in the same job each run (about
half an hour): it is too large for the Actions cache.

The SSH and command helpers are the power-cut test's (`tools/power-cut/vm.mjs`).

## The check

`run.mjs`, on a copy of the PC:

1. As `orrery`, installs this commit's x64 installer silently and per user, as the updater does,
   and finds `Orrery.exe` from its uninstall entry, as release acceptance does.
2. Runs the probe's `interrupt` in the **installed** `Orrery.exe` as Node (`ELECTRON_RUN_AS_NODE`,
   as the app runs its daemon), so the first-run boundary, the boot identity and the daemon are
   the installed build's own. The probe reserves a first-run workspace as setup does, starts the
   installed daemon with the reservation's launch token (it attests itself as the writer), checks
   the same-boot routes and leaves without settling anything. The daemon ends with the SSH session
   that started it (the report's `daemon running at restart` records it), so the restart finds an
   unsettled attempt whose writer already ended, not one Windows ended.
3. Restarts Windows (`Restart-Computer`, a full boot) while QEMU keeps running, as a PC stays on.
4. Runs the probe's `after-restart`. R1: the fence's boot id changed, on the same host. R2: the
   session is offered as a previous boot's. R3: ending it still refuses another attempt id, and
   while anything holds the fence, and writes nothing. R4: a person's confirmation settles it, the
   journal verifies strictly, and nothing is offered any more.

The probe is `packages/app/test/windows-restart/restart-probe.ts`, bundled by
`packages/app/scripts/build-restart-probe.js`. `report.json` and `summary.md` (also the job
summary) record every boot identity before and after the restart.

## Limits

- The installer is this commit's unsigned build: this is not a signed-candidate receipt.
- The probe drives setup's ownership journal and the installed daemon, not the app's window.
- Only Restart is checked. Shut down with Fast Startup resumes the kernel session; a later check
  can add it.
