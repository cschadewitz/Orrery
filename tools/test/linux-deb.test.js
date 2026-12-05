/**
 * #853: the rc.2 Linux tarball aborted on stock Ubuntu 24.04 because Chromium's sandbox could
 * neither create a user namespace (AppArmor restricts them) nor use the SUID helper (a
 * download cannot carry root:4755). The supported install there is the .deb, whose root
 * install script loads an AppArmor profile for /opt/Orrery/orrery-desktop alone. These checks hold the
 * packaging and the workflow's install-and-launch proof to that, with the locked builder.
 */
import { execFileSync, spawnSync } from "node:child_process";
import {
  chmodSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readlinkSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import afterPack from "../../packages/app/scripts/after-pack.js";
import { stripSharedWrite } from "../../packages/app/scripts/linux-file-modes.js";

const appRequire = createRequire(new URL("../../packages/app/package.json", import.meta.url));
const builderRequire = createRequire(appRequire.resolve("electron-builder"));
const packagerRequire = createRequire(builderRequire.resolve("app-builder-lib"));
const { load } = packagerRequire("js-yaml");
const { AppInfo } = packagerRequire("./appInfo.js");
const { LinuxTargetHelper } = packagerRequire("./targets/LinuxTargetHelper.js");
const { computeArchToTargetNamesMap } = packagerRequire("./targets/targetFactory.js");
const { convertIcon } = packagerRequire("./util/iconConverter.js");
const { Platform } = builderRequire("app-builder-lib");
const { Arch } = builderRequire("builder-util");

const config = load(readFileSync(new URL("../../packages/app/electron-builder.yml", import.meta.url), "utf8"));
const metadata = JSON.parse(readFileSync(new URL("../../packages/app/package.json", import.meta.url), "utf8"));
const workflow = load(readFileSync(new URL("../../.github/workflows/desktop.yml", import.meta.url), "utf8"));
const templates = packagerRequire
  .resolve("app-builder-lib/templates/linux/after-install.tpl")
  .replace(/after-install\.tpl$/, "");
const template = (name) => readFileSync(`${templates}${name}`, "utf8");

it("builds a .deb for both architectures beside the existing Linux targets", () => {
  const targets = computeArchToTargetNamesMap(
    new Map(),
    { platformSpecificBuildOptions: config.linux },
    Platform.LINUX,
  );
  expect(Object.fromEntries([...targets].map(([arch, names]) => [Arch[arch], [...names].sort()]))).toEqual({
    x64: ["AppImage", "deb", "tar.gz"],
    arm64: ["deb", "tar.gz"],
  });
});

it("has the Debian control fields fpm requires, under a lowercase package name", () => {
  // Never `orca`: Ubuntu Desktop's screen reader is package `orca` and owns /usr/bin/orca, rename-keep: the screen reader
  // so apt would take this for a version of it. Nor a declared relationship with it.
  expect(config.deb.packageName).toBe("orrery-desktop");
  for (const key of ["conflicts", "replaces", "provides", "breaks"]) expect(config.deb[key]).toBeUndefined();
  // Across the rename the package replaces and conflicts with the v0.8 package, and nothing
  // else (#1091 adds it; until then there is no fpm option at all).
  const PRE_RENAME_PACKAGE = "orca-desktop"; // rename-keep: the package name up to v0.8
  // Its other fpm argument installs /usr/bin/orrery (desktop-cli.test.js).
  if (config.deb.fpm !== undefined)
    expect(config.deb.fpm.filter((arg) => arg.startsWith("--"))).toEqual([
      `--replaces=${PRE_RENAME_PACKAGE}`,
      `--conflicts=${PRE_RENAME_PACKAGE}`,
    ]);
  expect(config.deb.maintainer).toBeTruthy();
  expect(metadata.homepage).toMatch(/^https:\/\//);
  // The install path the builder's scripts and profile name, and the binary a tester runs.
  const info = new AppInfo({ config, metadata }, undefined, config.linux);
  expect(info.sanitizedProductName).toBe("Orrery");
  expect(config.linux.executableName).toBe("orrery-desktop");
  // The postinst is the repository's (no setuid fallback, no cache refreshes); the postrm
  // and the AppArmor profile stay electron-builder's.
  expect(config.deb.afterInstall).toBe("build/linux/after-install.tpl");
  for (const key of ["afterRemove", "appArmorProfile"]) {
    expect(config.deb[key]).toBeUndefined();
    expect(config.linux[key]).toBeUndefined();
  }
  expect(config.linux.afterInstall).toBeUndefined();
});

it("installs a desktop entry, icon and command none of which the screen reader owns", async () => {
  const helper = new LinuxTargetHelper({
    appInfo: new AppInfo({ config, metadata }, undefined, config.linux),
    executableName: config.linux.executableName,
    platformSpecificBuildOptions: config.linux,
    config,
    info: { metadata },
    fileAssociations: [],
  });
  expect(helper.getDesktopFileName()).toBe("orrery-desktop");
  const entry = await helper.computeDesktopEntry(config.linux);
  expect(entry).toContain("Exec=/opt/Orrery/orrery-desktop %U");
  expect(entry).toContain("Icon=orrery-desktop\n");
});

// #1556: with only build/icon.png the .deb installed one 1024x1024 icon, a size Ubuntu 24.04's
// hicolor index has no directory for, and GNOME drew a generic gear. Resolve the Linux icon the
// way electron-builder does (FpmTarget installs each as hicolor/<size>x<size>/apps/<exe>.png).
it("installs the launcher icon in every standard hicolor size", async () => {
  expect(config.linux.icon).toBe("build/icons");
  const app = fileURLToPath(new URL("../../packages/app/", import.meta.url));
  const outDir = mkdtempSync(join(tmpdir(), "orrery-linux-icons-"));
  try {
    const result = await convertIcon({
      sources: [config.linux.icon],
      fallbackSources: [],
      roots: [join(app, config.directories.buildResources), app],
      format: "set",
      outDir,
    });
    expect(result.error).toBeUndefined();
    expect(result.isFallback).toBeFalsy();
    const sizes = [16, 24, 32, 48, 64, 128, 256, 512];
    expect(result.icons.map((icon) => icon.size)).toEqual(sizes);
    for (const icon of result.icons) {
      // A PNG's IHDR: width and height, big-endian, at bytes 16 and 20. The name is the size
      // electron-builder installs it under; the pixels have to agree.
      const png = readFileSync(icon.file);
      expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([icon.size, icon.size]);
    }
  } finally {
    rmSync(outDir, { recursive: true, force: true });
  }
  const run = workflow.jobs.package.steps.find(
    (s) => s.name === "The .deb installs and launches sandboxed on stock Ubuntu",
  ).run;
  expect(run).toContain("grep -qx 'Icon=orrery-desktop' /usr/share/applications/orrery-desktop.desktop");
  expect(run).toContain("for size in 16 24 32 48 64 128 256 512; do");
  expect(run).toContain('test "$(dpkg -S "$icon")" = "orrery-desktop: $icon"');
});

it("uses electron-builder's scoped userns profile and its removal script", () => {
  const profile = template("apparmor-profile.tpl");
  expect(profile).toContain('"/opt/${sanitizedProductName}/${executable}"');
  expect(profile).toMatch(/^\s*userns,$/m);
  expect(template("after-remove.tpl")).toContain("apparmor_parser --remove");
});

// Cal's review: electron-builder's postinst falls back to a setuid helper and refreshes the
// MIME and desktop caches. The repository's never does either.
const postinstTemplate = readFileSync(
  new URL("../../packages/app/build/linux/after-install.tpl", import.meta.url),
  "utf8",
);
const code = postinstTemplate
  .split("\n")
  .filter((line) => !/^\s*#/.test(line))
  .join("\n");

it("has a postinst that never makes the helper setuid and leaves cache refreshes to dpkg triggers", () => {
  expect(code).not.toMatch(/4755|[ug]?\+s\b|update-mime-database|update-desktop-database|no-sandbox|userns=0/);
  expect(code).toContain('chmod 0755 "$HELPER"');
  expect(code).toContain("HELPER='/opt/${sanitizedProductName}/chrome-sandbox'");
  expect(code).toContain("PROFILE_TARGET='/etc/apparmor.d/${executable}'");
  expect(code).toContain("apparmor_parser --replace --write-cache --skip-read-cache");
  // Only the two macros electron-builder fills; any other ${name} would throw at build time.
  expect(new Set([...postinstTemplate.matchAll(/\$\{([a-zA-Z]+)\}/g)].map((m) => m[1]))).toEqual(
    new Set(["executable", "sanitizedProductName"]),
  );
});

describe("the postinst, run against a fake root", () => {
  // The rendered script with every absolute path it touches moved under a scratch root, on a
  // PATH holding only core utilities: no update-alternatives or ischroot, and AppArmor tools
  // only as the stubs a case asks for: `apparmor` is "absent", "disabled", "unparsable"
  // (preflight fails), "fails" (live load fails) or "loads"; `chroot` stubs ischroot true.
  const run = ({ restricted, profileLoaded = false, helperMode = 0o4755, apparmor = "absent", chroot = false }) => {
    const root = mkdtempSync(join(tmpdir(), "orrery-postinst-"));
    try {
      const bin = join(root, "bin");
      for (const dir of [
        "bin",
        "opt/Orrery/resources",
        "usr/bin",
        "etc/apparmor.d",
        "proc/sys/kernel",
        "sys/kernel/security/apparmor",
      ])
        mkdirSync(join(root, dir), { recursive: true });
      for (const tool of ["bash", "cat", "chmod", "cp", "grep", "ln", "readlink", "rm"])
        symlinkSync(execFileSync("bash", ["-c", `command -v ${tool}`], { encoding: "utf8" }).trim(), join(bin, tool));
      const profiles = join(root, "sys/kernel/security/apparmor/profiles");
      if (apparmor !== "absent") {
        const stub = (name, body) => {
          writeFileSync(join(bin, name), `#!${join(bin, "bash")}\n${body}\n`);
          chmodSync(join(bin, name), 0o755);
        };
        stub("apparmor_status", apparmor === "disabled" ? "exit 1" : "exit 0");
        // --skip-kernel-load is the preflight parse; --replace the live load.
        const preflight = apparmor === "unparsable" ? "exit 1" : "exit 0";
        const replace =
          apparmor === "loads"
            ? `echo 'orrery-desktop (unconfined)' >> '${profiles}'; exit 0`
            : "echo 'apparmor_parser: load failed' >&2; exit 1";
        stub(
          "apparmor_parser",
          `case "$1" in --skip-kernel-load) ${preflight} ;; --replace) ${replace} ;; esac; exit 0`,
        );
        writeFileSync(join(root, "opt/Orrery/resources/apparmor-profile"), "profile orrery-desktop {}\n");
      }
      if (chroot) {
        writeFileSync(join(bin, "ischroot"), `#!${join(bin, "bash")}\nexit 0\n`);
        chmodSync(join(bin, "ischroot"), 0o755);
      }
      writeFileSync(join(root, "opt/Orrery/orrery-desktop"), "");
      writeFileSync(join(root, "opt/Orrery/chrome-sandbox"), "");
      chmodSync(join(root, "opt/Orrery/chrome-sandbox"), helperMode);
      writeFileSync(join(root, "proc/sys/kernel/apparmor_restrict_unprivileged_userns"), restricted ? "1\n" : "0\n");
      writeFileSync(
        join(root, "sys/kernel/security/apparmor/profiles"),
        profileLoaded ? "orrery-desktop (unconfined)\n" : "",
      );
      const script = postinstTemplate
        .replaceAll("${executable}", "orrery-desktop")
        .replaceAll("${sanitizedProductName}", "Orrery")
        .replaceAll("/usr/bin/ischroot", `${bin}/ischroot`)
        .replaceAll(/(['"( ])\/(opt|usr\/bin|etc\/apparmor\.d|proc\/sys|sys\/kernel)\//g, `$1${root}/$2/`);
      writeFileSync(join(root, "postinst"), script);
      const result = spawnSync(join(bin, "bash"), [join(root, "postinst"), "configure"], {
        env: { PATH: bin },
        encoding: "utf8",
      });
      return {
        status: result.status,
        stderr: result.stderr,
        helper: lstatSync(join(root, "opt/Orrery/chrome-sandbox")).mode & 0o7777,
        link: readlinkSync(join(root, "usr/bin/orrery-desktop")),
        root,
      };
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  };

  it("resets a setuid helper to 0755 and links the command where user namespaces are open", () => {
    const result = run({ restricted: false });
    expect(result.status).toBe(0);
    expect(result.helper).toBe(0o755);
    expect(result.link).toBe(`${result.root}/opt/Orrery/orrery-desktop`);
  });

  it("succeeds without loading anything inside a chroot, even with the restriction on", () => {
    expect(run({ restricted: true, chroot: true }).status).toBe(0);
  });

  it("succeeds with AppArmor absent where the restriction is off", () => {
    expect(run({ restricted: false, apparmor: "absent" }).status).toBe(0);
  });

  // Cal's fourth review: with the restriction on, a profile already loaded by an earlier
  // version must never pass for this install's own. Every way of not loading it refuses.
  it.each([
    ["AppArmor tools are absent", "absent", "AppArmor is not enabled"],
    ["AppArmor is not enabled", "disabled", "AppArmor is not enabled"],
    ["the preflight parse fails", "unparsable", "cannot parse"],
  ])("refuses where the restriction is on, %s, and a stale profile is loaded", (_, apparmor, message) => {
    const result = run({ restricted: true, profileLoaded: true, apparmor });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain(message);
    expect(result.stderr).toContain("The sandbox is not disabled and the helper is not made setuid.");
    expect(result.helper).toBe(0o755);
  });

  it("loads the profile and succeeds where AppArmor is present and the restriction is on", () => {
    expect(run({ restricted: true, apparmor: "loads" }).status).toBe(0);
  });

  // Cal's third review: under `set -e` a failed load used to exit before any explanation, and
  // a profile an earlier version left loaded must not pass for this one.
  it("refuses with an explanation when loading the profile fails, even with a stale one loaded", () => {
    const result = run({ restricted: true, profileLoaded: true, apparmor: "fails" });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("apparmor_parser could not load the AppArmor profile");
    expect(result.stderr).toContain("The sandbox is not disabled and the helper is not made setuid.");
    expect(result.helper).toBe(0o755);
  });

  it("refuses clearly, without weakening anything, where the restriction is on and no profile loaded", () => {
    const result = run({ restricted: true });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("restricts unprivileged user namespaces");
    expect(result.stderr).toContain("The sandbox is not disabled and the helper is not made setuid.");
    expect(result.helper).toBe(0o755);
  });
});

// Cal's third review: `a && b` under `set -e` does not stop on a failing `a`. Run the step's
// own guards against an extracted-control directory and require each to stop the gate.
describe("the .deb step's maintainer-script guards", () => {
  const step = () =>
    workflow.jobs.package.steps.find((s) => s.name === "The .deb installs and launches sandboxed on stock Ubuntu").run;
  const guards = () => {
    const run = step();
    const start = run.indexOf("          for unexpected in ".trimStart());
    const end = run.indexOf('grep -qx "EXECUTABLE=');
    expect(start).toBeGreaterThan(0);
    expect(end).toBeGreaterThan(start);
    return run.slice(start, end);
  };
  const gate = (files) => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-deb-control-"));
    try {
      for (const [name, body] of Object.entries(files)) writeFileSync(join(dir, name), body);
      return spawnSync("bash", ["-c", `set -euo pipefail\nscripts=${dir}\n${guards()}\necho GATE-PASSED`], {
        encoding: "utf8",
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  };
  const valid = { postinst: "#!/bin/bash\nexit 0\n", postrm: "#!/bin/bash\nexit 0\n" };

  it("passes a control directory with only valid postinst and postrm", () => {
    expect(gate(valid).stdout).toContain("GATE-PASSED");
  });

  it.each(["preinst", "prerm", "triggers"])("stops on an unexpected %s", (name) => {
    const result = gate({ ...valid, [name]: "#!/bin/bash\n" });
    expect(result.status).not.toBe(0);
    expect(result.stdout).not.toContain("GATE-PASSED");
  });

  it.each(["postinst", "postrm"])("stops when %s is not valid bash", (name) => {
    const result = gate({ ...valid, [name]: "if then fi (\n" });
    expect(result.status).not.toBe(0);
    expect(result.stdout).not.toContain("GATE-PASSED");
  });

  it("states every check as its own command, never mid-way through an && list", () => {
    expect(step()).not.toMatch(/^\s*(?:test|bash -n|grep -q)[^\n]*&&/m);
  });
});

// The Electron zip unpacks 0666/0777 on the build hosts, and fpm copies modes verbatim: the
// first hosted run of the install step refused a .deb whose /opt/Orrery/orrery binary was world-writable.
it("removes group and other write from the unpacked Linux tree before targets are built", () => {
  expect(config.afterPack).toBe("./scripts/after-pack.js");
  const root = mkdtempSync(join(tmpdir(), "orrery-linux-modes-"));
  try {
    mkdirSync(join(root, "locales"));
    writeFileSync(join(root, "orrery"), "");
    writeFileSync(join(root, "chrome-sandbox"), "");
    writeFileSync(join(root, "locales/en-US.pak"), "");
    symlinkSync("orrery", join(root, "link"));
    chmodSync(join(root, "orrery"), 0o777);
    chmodSync(join(root, "chrome-sandbox"), 0o755);
    chmodSync(join(root, "locales/en-US.pak"), 0o666);
    chmodSync(join(root, "locales"), 0o777);
    afterPack({ electronPlatformName: "linux", appOutDir: root });
    const mode = (path) => lstatSync(join(root, path)).mode & 0o7777;
    expect(mode("orrery")).toBe(0o755);
    expect(mode("chrome-sandbox")).toBe(0o755);
    expect(mode("locales/en-US.pak")).toBe(0o644);
    expect(mode("locales")).toBe(0o755);
    expect(stripSharedWrite(root)).toEqual([]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("installs the .deb and launches it sandboxed on a restricted GitHub-hosted runner", () => {
  const steps = workflow.jobs.package.steps;
  const step = steps.find((candidate) => candidate.name === "The .deb installs and launches sandboxed on stock Ubuntu");
  expect(step.if).toBe("matrix.name == 'linux' && runner.environment == 'github-hosted'");
  expect(steps.indexOf(step)).toBeGreaterThan(steps.findIndex((candidate) => candidate.name === "Package"));
  const run = step.run;
  expect(run).toContain('apt-get install -y -q "$deb"');
  expect(run).toContain('test "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" = 1');
  expect(run).toContain("grep -q '^orrery-desktop ' /sys/kernel/security/apparmor/profiles");
  // The screen reader is installed first and must come through untouched.
  expect(run).toContain("apt-get install -y -q --no-install-recommends orca\n"); // rename-keep: the screen reader's package
  expect(run.match(/test "\$\(reader\)" = "\$before"/g)).toHaveLength(3);
  // The CLI (#1207): the package's own /usr/bin/orrery reaches this build beside the screen
  // reader, and goes with the package.
  expect(run).toContain("test \"$(dpkg -S /usr/bin/orrery)\" = 'orrery-desktop: /usr/bin/orrery'");
  // The CLI reports the root package.json version, which a rehearsal does not restamp.
  expect(run).toContain('test "$(orrery --version)" = "$CLI_VERSION"');
  expect(step.env.CLI_VERSION).toBe("${{ steps.version.outputs.cli }}");
  expect(run).toContain("test ! -e /usr/bin/orrery");
  expect(step.env.VERSION).toBe("${{ steps.version.outputs.version }}");
  expect(run).toContain('test "$(dpkg-deb -f "$deb" Package)" = orrery-desktop');
  // Numeric modes, special bits included, in the payload and once installed.
  expect(run).toContain("m.mode & 0o7000");
  expect(run).toContain("test \"$(stat -c '%a %u:%g' /opt/Orrery/chrome-sandbox)\" = '755 0:0'");
  expect(run).toContain("-perm /7000");
  // The generated postinst is read and held to the template's promises.
  expect(run).toContain(`grep -qx 'chmod 0755 "$HELPER"' "$scripts/postinst"`);
  expect(run).toContain("update-mime-database|update-desktop-database");
  expect(run).toContain("grep -qx 'Exec=/opt/Orrery/orrery-desktop %U' /usr/share/applications/orrery-desktop.desktop");
  expect(run).toContain("grep -qx 'StartupWMClass=orrery-desktop' /usr/share/applications/orrery-desktop.desktop");
  expect(run).toContain('test "$(id -u)" != 0');
  expect(run).toContain("sha256sum Orrery-*.deb");
  expect(run).toContain("/ns/user");
  // The daemon is /opt/Orrery/orrery-desktop too (run as Node), so it must not be taken for the browser.
  expect(run).toContain("*orrery-daemon.mjs*) ;;");
  expect(run).toContain('kill -TERM "$main"');
  expect(run).toContain("apt-get remove -y -q orrery-desktop");
  expect(run).not.toMatch(/apt-get (?:remove|purge)[^\n]* orrery$/m);
  // The proof is that the package alone is enough: no sandbox bypass, no profile of the
  // job's own, no lifting the restriction. Lines that only search for those words (the
  // maintainer-script checks) are not commands that do them.
  const commands = run
    .split("\n")
    .filter((line) => !/\bgrep\b/.test(line))
    .join("\n");
  expect(commands).not.toMatch(
    /--no-sandbox|ORRERY_SMOKE_NO_SANDBOX|apparmor_parser|\/etc\/apparmor\.d\/[^o]|userns=0|chmod/,
  );
  const upload = steps.find((candidate) => candidate.name === "Upload the artifacts");
  expect(upload.with.path).toContain("packages/app/dist/release/*.deb");
});
