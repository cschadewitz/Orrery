/**
 * The inspector against a synthetic candidate (#772): one consistent set, then each kind of
 * mismatch or absent evidence it must refuse. Fixtures are benign placeholders; nothing is
 * launched, installed, signed or fetched.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { NOT_ESTABLISHED, classify, daemonLayout, daemonVersion, inspect } from "../../package-validation/inspect.js";
import {
  FONTS,
  HOOK_BUILD_RULE,
  WORKER_BUILD_RULE,
  workerFiles,
  appAsar,
  appImage,
  blockmap,
  debPackage,
  claudeHookBody,
  HOOK_ENTRY_COMMENTS,
  daemon,
  legacyDaemon,
  linuxArchive,
  makePe,
  makeSource,
  rendererHtml,
  updateMetadata,
  unicodePathExtra,
  windowsArchive,
  windowsNative,
  writeCandidate,
} from "./fixtures.js";

const VERSION = "9.8.7";
const cleanup = [];
let source;

beforeAll(() => {
  source = makeSource(VERSION);
  cleanup.push(source.root);
});
afterAll(() => {
  for (const dir of cleanup.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function scratch() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-package-validation-artifacts-"));
  cleanup.push(dir);
  return dir;
}

function fullSet(overrides = {}) {
  const installer = makePe("x86");
  return {
    [`Orrery-${VERSION}-linux-x64.tar.gz`]: linuxArchive(VERSION, "x64"),
    [`Orrery-${VERSION}-linux-arm64.tar.gz`]: linuxArchive(VERSION, "arm64"),
    [`Orrery-${VERSION}-linux-x86_64.AppImage`]: appImage(),
    [`Orrery-${VERSION}-linux-amd64.deb`]: debPackage(),
    [`Orrery-${VERSION}-linux-arm64.deb`]: debPackage(),
    [`Orrery-${VERSION}-win-x64.zip`]: windowsArchive(VERSION, "x64", source),
    [`Orrery-${VERSION}-win-x64.exe`]: installer,
    [`Orrery-${VERSION}-win-x64.exe.blockmap`]: blockmap(installer.length),
    "latest-x64.yml": updateMetadata(VERSION, "x64", installer),
    [`orrery-daemon-${VERSION}.mjs`]: daemon(VERSION),
    ...overrides,
  };
}

function run(artifacts, options = {}) {
  const dir = scratch();
  const { manifestPath, paths } = writeCandidate(
    dir,
    options.commit ?? source.commit,
    options.version ?? VERSION,
    artifacts,
    options,
  );
  return inspect({
    candidatePath: manifestPath,
    sourceRoot: options.sourceRoot ?? source.root,
    artifactPaths: options.only ? paths.filter((p) => options.only.some((n) => p.endsWith(n))) : paths,
    allowPartial: options.allowPartial,
  });
}

const refusal = (report, file) => report.artifacts.find((a) => a.file === file)?.refusal;

describe("a consistent synthetic candidate", () => {
  it("is consistent and complete, and says what it does not establish", () => {
    const report = run(fullSet());
    expect(report.artifacts.filter((a) => a.status !== "consistent")).toEqual([]);
    expect(report.crossChecks.failures).toEqual([]);
    expect(report).toMatchObject({
      status: "consistent",
      complete: true,
      absent: [],
      candidate: { commit: source.commit, version: VERSION },
    });
    expect(report.notEstablished).toBe(NOT_ESTABLISHED);
    const windows = report.artifacts.find((a) => a.kind === "windows-archive");
    expect(windows.checks).toContain("native-diagnostics:resources/native/diagnostics/win32-x64/");
    expect(windows.observations.appUpdateConfig).toEqual({ publisherName: "absent", url: "https://updates.invalid/" });
    const linux = report.artifacts.find((a) => a.file.endsWith("linux-x64.tar.gz"));
    expect(linux.checks).toEqual(
      expect.arrayContaining(["bundled-daemon-version", "renderer-csp-matches-source", "renderer-font-count"]),
    );
    expect(report.crossChecks.checks).toEqual(
      expect.arrayContaining([
        "latest-x64.yml:sha512",
        `Orrery-${VERSION}-win-x64.exe:blockmap-covers-installer`,
        "daemon-identical:linux-archive+daemon",
      ]),
    );
  });

  it("reports an unsigned installer as unsigned and an embedded certificate as unverified, never signed", () => {
    const unsigned = run(fullSet()).artifacts.find((a) => a.kind === "windows-installer");
    expect(unsigned.observations.authenticode).toBe("absent-unsigned");
    const installer = makePe("x86", { certificate: true });
    const report = run(
      fullSet({
        [`Orrery-${VERSION}-win-x64.exe`]: installer,
        [`Orrery-${VERSION}-win-x64.exe.blockmap`]: blockmap(installer.length),
        "latest-x64.yml": updateMetadata(VERSION, "x64", installer),
      }),
    );
    expect(report.status).toBe("consistent");
    expect(report.artifacts.find((a) => a.kind === "windows-installer").observations.authenticode).toBe(
      "certificate-table-present-unverified",
    );
    expect(JSON.stringify(report)).not.toMatch(/"signed"|"trusted"|"accepted"/);
  });
});

describe("identity refusals", () => {
  it("refuses a hash that differs from the candidate manifest", () => {
    const dir = scratch();
    const { manifestPath, paths } = writeCandidate(dir, source.commit, VERSION, fullSet());
    writeFileSync(paths[0], Buffer.concat([readFileSync(paths[0]), Buffer.from([0])]));
    expect(() => inspect({ candidatePath: manifestPath, sourceRoot: source.root, artifactPaths: paths })).toThrow(
      /artifact_hash_mismatch/,
    );
  });

  it("refuses an artifact the manifest does not name", () => {
    const dir = scratch();
    const { manifestPath, paths } = writeCandidate(dir, source.commit, VERSION, {
      [`orrery-daemon-${VERSION}.mjs`]: daemon(VERSION),
    });
    const stray = join(dir, "stray.bin");
    writeFileSync(stray, "x");
    expect(() =>
      inspect({ candidatePath: manifestPath, sourceRoot: source.root, artifactPaths: [...paths, stray] }),
    ).toThrow(/artifact_not_in_candidate/);
  });

  it("refuses absent artifacts unless partial inspection is explicit, and then reports it", () => {
    const only = [`orrery-daemon-${VERSION}.mjs`];
    expect(() => run(fullSet(), { only })).toThrow(/candidate_artifacts_absent/);
    const partial = run(fullSet(), { only, allowPartial: true });
    expect(partial.complete).toBe(false);
    expect(partial.absent).toHaveLength(9);
  });

  it("refuses a source checkout at another commit, with local changes, or at another version", () => {
    expect(() => run(fullSet(), { commit: "0".repeat(40) })).toThrow(/source_commit_mismatch/);
    const dirty = makeSource(VERSION);
    cleanup.push(dirty.root);
    dirty.write("packages/app/renderer/index.html", rendererHtml("default-src *"));
    expect(() => run(fullSet(), { commit: dirty.commit, sourceRoot: dirty.root })).toThrow(/source_modified/);
    const other = makeSource("9.8.8");
    cleanup.push(other.root);
    expect(() => run(fullSet(), { commit: other.commit, sourceRoot: other.root })).toThrow(/source_version_mismatch/);
  });

  it("refuses malformed manifests and out-of-scope names", () => {
    expect(() => run(fullSet(), { manifestOverride: { commit: "ABC" } })).toThrow(/candidate_manifest_invalid/);
    expect(() => run(fullSet(), { manifestOverride: { extra: true } })).toThrow(/candidate_manifest_invalid/);
    expect(() => classify(`Orrery-${VERSION}-mac-arm64.dmg`, VERSION)).toThrow(/artifact_out_of_scope/);
    expect(() => classify(`Orrery-1.0.0-win-x64.exe`, VERSION)).toThrow(/artifact_unrecognized/);
  });

  // #853: the .deb is the supported Ubuntu 24.04 install, so a release set carries it.
  it("classifies Debian packages by their Debian architecture names", () => {
    expect(classify(`Orrery-${VERSION}-linux-amd64.deb`, VERSION)).toEqual({
      kind: "deb",
      platform: "linux",
      arch: "x64",
    });
    expect(classify(`Orrery-${VERSION}-linux-arm64.deb`, VERSION)).toEqual({
      kind: "deb",
      platform: "linux",
      arch: "arm64",
    });
    expect(() => classify(`Orrery-${VERSION}-linux-x64.deb`, VERSION)).toThrow(/artifact_unrecognized/);
  });

  it("refuses a .deb that is not a Debian package", () => {
    const name = `Orrery-${VERSION}-linux-amd64.deb`;
    const refused = (bytes) => {
      const report = run({ [name]: bytes }, { allowPartial: true });
      expect(report.status).toBe("refused");
      return report.artifacts.find((artifact) => artifact.file === name).refusal;
    };
    expect(refused(Buffer.from("not an archive"))).toMatch(/^ar_magic_missing/);
    expect(
      refused(
        debPackage([
          ["debian-binary", "3.0\n"],
          ["control.tar.xz", "c"],
          ["data.tar.xz", "d"],
        ]),
      ),
    ).toMatch(/^deb_format_invalid/);
    expect(
      refused(
        debPackage([
          ["debian-binary", "2.0\n"],
          ["data.tar.xz", "d"],
        ]),
      ),
    ).toMatch(/^deb_format_invalid/);
  });
});

describe("content refusals", () => {
  const linux = `Orrery-${VERSION}-linux-x64.tar.gz`;
  const windows = `Orrery-${VERSION}-win-x64.zip`;
  const archive = (platform, extra) =>
    platform === "linux"
      ? { [linux]: linuxArchive(VERSION, "x64", { extra }) }
      : { [windows]: windowsArchive(VERSION, "x64", source, { extra }) };

  it("refuses an understated EOCD count hiding a trailing traversal entry", () => {
    const bytes = windowsArchive(VERSION, "x64", source, { extra: [{ name: "../unseen", body: "x" }] });
    const count = bytes.readUInt16LE(bytes.length - 22 + 10);
    expect(count).toBe(17);
    bytes.writeUInt16LE(count - 1, bytes.length - 22 + 8);
    bytes.writeUInt16LE(count - 1, bytes.length - 22 + 10);
    expect(refusal(run({ [windows]: bytes }), windows)).toMatch(/zip_directory_invalid/);
  });

  it.each(["../unicode-escape", "Orrery.exe"])("refuses a Unicode-path override to %j", (effectiveName) => {
    const extra = unicodePathExtra("safe/name", effectiveName);
    for (const fields of [{ localExtra: extra }, { centralExtra: extra }, { localExtra: extra, centralExtra: extra }]) {
      const report = run(archive("win", [{ name: "safe/name", body: "x", ...fields }]));
      expect(refusal(report, windows)).toMatch(/zip_extra_unsupported/);
    }
  });

  it.each(["releaseDate", "blockMapSize"])("refuses malformed %s with an otherwise complete update set", (field) => {
    const set = fullSet();
    set["latest-x64.yml"] =
      field === "releaseDate"
        ? set["latest-x64.yml"].replace(/^releaseDate:.*$/m, "releaseDate: [unterminated")
        : set["latest-x64.yml"].replace(/^path:/m, "    blockMapSize: [unterminated\npath:");
    expect(refusal(run(set), "latest-x64.yml")).toMatch(/update_metadata_invalid/);
  });

  it("refuses global PAX linkpath overrides in an otherwise consistent Linux archive", () => {
    const report = run({
      [linux]: linuxArchive(VERSION, "x64", {
        globalPax: { linkpath: "../../outside" },
        extra: [{ name: "link", kind: "symlink", linkName: "safe" }],
      }),
    });
    expect(report.status).toBe("refused");
    expect(refusal(report, linux)).toMatch(/tar_global_pax_unsupported/);
  });

  describe("tar/PAX contract in a packaged Linux archive", () => {
    const top = `Orrery-${VERSION}`;
    const deep = `${top}/resources/${"long-directory-name/".repeat(8)}payload.txt`;

    it("accepts safe long PAX paths and link targets inside the archive root", () => {
      expect(Buffer.byteLength(deep)).toBeGreaterThan(155);
      const report = run({
        [linux]: linuxArchive(VERSION, "x64", {
          extra: [
            { name: deep, body: "x" },
            { name: `${top}/resources/deep-link`, kind: "symlink", linkName: deep.slice(top.length + 11) },
          ],
        }),
      });
      expect(report.artifacts[0]).toMatchObject({ file: linux, status: "consistent" });
    });

    it.each([
      ["a long PAX path", { name: `${top}/${"x/".repeat(60)}../../../../${"../".repeat(60)}escape`, body: "x" }],
      [
        "a long PAX linkpath",
        // A safe shadowed ustar linkname, so the effective target is what gets refused.
        { name: `${top}/link`, kind: "symlink", linkName: `${"../".repeat(40)}etc/passwd`, rawLinkName: "placeholder" },
      ],
    ])("refuses %s that escapes the archive root", (_, entry) => {
      expect(refusal(run({ [linux]: linuxArchive(VERSION, "x64", { extra: [entry] }) }), linux)).toMatch(
        /archive_path_escapes|archive_link_escapes/,
      );
    });

    it("refuses a long path that traverses a stored symlink ancestor", () => {
      const report = run({
        [linux]: linuxArchive(VERSION, "x64", {
          extra: [
            { name: `${top}/${"a".repeat(120)}`, kind: "symlink", linkName: "." },
            { name: `${top}/${"a".repeat(120)}/file`, body: "x" },
          ],
        }),
      });
      expect(refusal(report, linux)).toMatch(/archive_ancestor_not_directory/);
    });

    it.each([
      ["size", "0"],
      ["GNU.sparse.map", "0,1"],
      ["mtime", "0"],
    ])("refuses per-member PAX %s with a report rather than ignoring it", (key, value) => {
      const report = run({
        [linux]: linuxArchive(VERSION, "x64", {
          extra: [{ name: `${top}/resources/x`, body: "x", pax: [[key, value]] }],
        }),
      });
      expect(report.status).toBe("refused");
      expect(refusal(report, linux)).toMatch(/tar_pax_key_unsupported/);
    });
  });

  describe("ASAR integrity and malformed packaged files (refused with a report, never a crash)", () => {
    const withAsar = (asar) => run({ [linux]: linuxArchive(VERSION, "x64", { asar }) });

    it.each([
      ["missing on one packed file", { "dist/bridge.js": null }, /asar_integrity_missing/],
      [
        "missing block hashes",
        { "dist/bridge.js": { algorithm: "SHA256", hash: "0".repeat(64) } },
        /asar_integrity_invalid/,
      ],
      [
        "a different algorithm",
        { "dist/bridge.js": { algorithm: "SHA1", hash: "0", blockSize: 4194304, blocks: ["0"] } },
        /asar_integrity_invalid/,
      ],
    ])("refuses ASAR integrity %s", (_, integrity, code) => {
      expect(refusal(withAsar(appAsar(VERSION, {}, { integrity })), linux)).toMatch(code);
    });

    it("reports tar members and ASAR entries separately", () => {
      const { observations } = run({ [linux]: linuxArchive(VERSION, "x64") }).artifacts[0];
      expect(observations.entries).toBe(11); // the tar members linuxArchive writes
      expect(observations.asarEntries).toBeGreaterThan(observations.entries);
    });

    it("counts integrity on every packed file", () => {
      const linuxResult = run({ [linux]: linuxArchive(VERSION, "x64") }).artifacts[0];
      const files = 8 + Object.keys(FONTS).length; // appAsar's packed files plus its font faces
      expect(linuxResult.checks).toContain(`asar-integrity:${files}-files`);
    });

    it.each([
      ["package.json that is not JSON", { "package.json": "{not json" }, /asar_package_invalid/],
      ["package.json that is null", { "package.json": "null" }, /asar_package_invalid/],
      ["package.json that is an array", { "package.json": "[]" }, /asar_package_invalid/],
    ])("refuses %s", (_, overrides, code) => {
      const report = withAsar(appAsar(VERSION, overrides));
      expect(report.status).toBe("refused");
      expect(refusal(report, linux)).toMatch(code);
    });

    // An `unpacked` flag would take a file out of integrity coverage, and nothing checks
    // app.asar.unpacked/ against the tree, so any entry carrying one is refused.
    it.each([
      ["a renderer font marked unpacked: true", "dist/renderer/assets/extra-h4sh.woff2", true, false],
      ["index.html marked unpacked: true", "dist/renderer/index.html", true, false],
      ['a packed file marked unpacked: "no", integrity removed', "node_modules/dep-a/index.js", "no", true],
      ["a packed file marked unpacked: 1, integrity removed", "node_modules/dep-a/index.js", 1, true],
      ["a file marked unpacked: true, with no offset, integrity or tree member", "dist/bridge.js", true, true],
    ])("refuses %s", (_, path, value, packed) => {
      const asar = packed
        ? appAsar(
            VERSION,
            {},
            {
              edit: (tree) => {
                const parts = path.split("/");
                let node = tree;
                for (const part of parts.slice(0, -1)) node = node.files[part];
                const entry = node.files[parts.at(-1)];
                delete entry.integrity;
                if (value === true) delete entry.offset;
                entry.unpacked = value;
              },
            },
          )
        : appAsar(VERSION, { [path]: { unpacked: value, size: 4 } });
      const report = withAsar(asar);
      expect(report.status).toBe("refused");
      expect(refusal(report, linux)).toBe(`asar_unpacked_unsupported: ${path}`);
    });
  });

  it("refuses archive-root-relative ASAR link escapes in a packaged application", () => {
    const report = run({
      [linux]: linuxArchive(VERSION, "x64", { asar: appAsar(VERSION, { "extra/link": { link: "../outside" } }) }),
    });
    expect(refusal(report, linux)).toMatch(/asar_link_escapes/);
  });

  it.each([
    "orrery.EXE",
    "Orrery.exe.",
    "Orrery.exe ",
    "file:stream",
    "NUL",
    "dir/CON.txt",
    "SAFEFO~1/file",
    "extra/é",
  ])("refuses Windows duplicate or ambiguous destination %j", (name) => {
    const report = run(archive("win", [{ name, body: "x" }]));
    expect(report.status).toBe("refused");
    expect(refusal(report, windows)).toMatch(/archive_(?:duplicate_entry|windows_path_invalid)/);
  });

  it("indexes Windows case aliases in member and raw link-target ancestors, in either order", () => {
    const cases = [
      [
        { name: "a", kind: "symlink", linkName: "." },
        { name: "A/b", kind: "symlink", linkName: ".." },
      ],
      [
        { name: "a", body: "x" },
        { name: "A/b", body: "x" },
      ],
      [
        { name: "a", kind: "symlink", linkName: "." },
        { name: "b", kind: "symlink", linkName: "A/../safe" },
      ],
      [
        { name: "safe/file", body: "x" },
        { name: "SAFE/FILE", body: "y" },
      ],
    ];
    for (const entries of cases) {
      for (const extra of [entries, [...entries].reverse()]) {
        const report = run(archive("win", extra));
        expect(refusal(report, windows)).toMatch(/archive_(?:ancestor_not_directory|duplicate_entry)/);
      }
    }
    expect(
      run(
        archive("linux", [
          { name: "a", body: "x" },
          { name: "A/b", body: "y" },
        ]),
      ).status,
    ).toBe("consistent");
  });

  it.each(["a./../safe", "a /payload", "file:stream", "NUL.txt", "SAFEFO~1/payload"])(
    "refuses ambiguous Windows link target %j",
    (linkName) => {
      const report = run(archive("win", [{ name: "link", kind: "symlink", linkName }]));
      expect(refusal(report, windows)).toMatch(/archive_windows_path_invalid/);
    },
  );

  it("refuses divergent ZIP filenames before inspecting the application tree", () => {
    const report = run(archive("win", [{ name: "safe/name", localName: "../evilxx", body: "x" }]));
    expect(refusal(report, windows)).toMatch(/zip_local_header_mismatch/);
  });

  it("refuses duplicate files mapping keys even with a complete update trio", () => {
    const set = fullSet();
    set["latest-x64.yml"] += "files:\n";
    const report = run(set);
    expect(report.status).toBe("refused");
    expect(refusal(report, "latest-x64.yml")).toMatch(/update_metadata_invalid/);
  });

  it.each(["linux", "win"])("refuses drive and UNC link targets in %s archives", (platform) => {
    for (const linkName of ["C:/outside", "c:outside", "./C:/outside", "//server/share", "\\\\server\\share"]) {
      const report = run(archive(platform, [{ name: "link", kind: "symlink", linkName }]));
      expect(report.status).toBe("refused");
      expect(report.artifacts[0].refusal).toMatch(/archive_link_escapes/);
    }
  });

  it.each(["linux", "win"])("refuses composed link and file ancestors in %s, in either order", (platform) => {
    const cases = [
      [
        { name: "a", kind: "symlink", linkName: "." },
        { name: "a/b", kind: "symlink", linkName: ".." },
      ],
      [
        { name: "a", kind: "symlink", linkName: "." },
        { name: "a/payload", body: "x" },
      ],
      [
        { name: "a", body: "file" },
        { name: "a/payload", body: "x" },
      ],
      [
        { name: "a", kind: "symlink", linkName: "." },
        { name: "b", kind: "symlink", linkName: "a/../.." },
      ],
      [
        { name: "a", body: "file" },
        { name: "b", kind: "symlink", linkName: "a/../safe" },
      ],
      [
        { name: "a", kind: "symlink", linkName: "." },
        { name: "b", kind: "symlink", linkName: "a/../safe" },
      ],
    ];
    if (platform === "linux") {
      cases.push(
        [
          { name: "a", kind: "hardlink", linkName: `Orrery-${VERSION}/resources.pak` },
          { name: "a/payload", body: "x" },
        ],
        [
          { name: "a", kind: "symlink", linkName: "." },
          { name: "b", kind: "hardlink", linkName: "a/payload" },
        ],
      );
    }
    for (const entries of cases) {
      for (const extra of [entries, [...entries].reverse()]) {
        const report = run(archive(platform, extra));
        expect(report.status).toBe("refused");
        // A hardlink through a link ancestor names no earlier regular file, so the tar reader
        // refuses it before the inspector's ancestor check would.
        expect(report.artifacts[0].refusal).toMatch(
          /archive_(?:ancestor_not_directory|link_escapes)|tar_hardlink_invalid/,
        );
      }
    }
  });

  it.each(["linux", "win"])("preserves implicit directories and ordinary sibling links in %s", (platform) => {
    const report = run(
      archive(platform, [
        { name: "safe/", kind: "directory" },
        { name: "safe/nested/payload", body: "x" },
        { name: "safe/link", kind: "symlink", linkName: "nested/payload" },
        { name: "safe/nested/up", kind: "symlink", linkName: "../link" },
        { name: "safe/nested/lexical", kind: "symlink", linkName: "../nested/../link" },
      ]),
    );
    expect(report.status).toBe("consistent");
  });
  const cases = [
    ["app version", linux, linuxArchive(VERSION, "x64", { asar: appAsar("0.1.0") }), /asar_version_mismatch/],
    [
      "bundled daemon version",
      linux,
      linuxArchive(VERSION, "x64", { daemonBody: daemon("9.8.6") }),
      /bundled_daemon_version_mismatch/,
    ],
    [
      "weakened CSP",
      linux,
      linuxArchive(VERSION, "x64", {
        asar: appAsar(VERSION, { "dist/renderer/index.html": rendererHtml("default-src 'self' 'unsafe-inline'") }),
      }),
      /csp_mismatch/,
    ],
    [
      "inline script",
      linux,
      linuxArchive(VERSION, "x64", {
        asar: appAsar(VERSION, { "dist/renderer/index.html": rendererHtml(undefined, "    <script>1</script>\n") }),
      }),
      /renderer_inline_script/,
    ],
    [
      "missing font",
      linux,
      linuxArchive(VERSION, "x64", {
        asar: appAsar(VERSION, { "dist/renderer/assets/Synthetic-Bold-h4sh.woff2": undefined }),
      }),
      /renderer_font_missing/,
    ],
    [
      "development package",
      linux,
      linuxArchive(VERSION, "x64", { asar: appAsar(VERSION, { "node_modules/vite/package.json": "{}" }) }),
      /asar_forbidden_entry: development package/,
    ],
    [
      "source map",
      linux,
      linuxArchive(VERSION, "x64", { asar: appAsar(VERSION, { "dist/main/index.js.map": "{}" }) }),
      /asar_forbidden_entry: source map/,
    ],
    [
      "missing preload",
      linux,
      linuxArchive(VERSION, "x64", { asar: appAsar(VERSION, { "dist/preload/index.cjs": undefined }) }),
      /asar_entry_missing/,
    ],
    [
      "path traversal",
      linux,
      linuxArchive(VERSION, "x64", { extra: [{ name: "../escape", body: "x" }] }),
      /archive_path_escapes/,
    ],
    [
      "escaping symlink",
      linux,
      linuxArchive(VERSION, "x64", {
        extra: [{ name: `Orrery-${VERSION}/evil`, kind: "symlink", linkName: "../../etc/passwd" }],
      }),
      /archive_link_escapes/,
    ],
    [
      "native resources on Linux",
      linux,
      linuxArchive(VERSION, "x64", {
        extra: [{ name: `Orrery-${VERSION}/resources/native/diagnostics/x.node`, body: "x" }],
      }),
      /native_resources_unexpected/,
    ],
    [
      "executable architecture",
      `Orrery-${VERSION}-linux-arm64.tar.gz`,
      linuxArchive(VERSION, "x64"),
      /executable_arch_mismatch/,
    ],
  ];
  it.each(cases)("refuses %s", (_label, file, bytes, pattern) => {
    const report = run(fullSet({ [file]: bytes }));
    expect(report.status).toBe("refused");
    expect(refusal(report, file)).toMatch(pattern);
  });

  it("refuses Windows native addons for another architecture and a stale native manifest", () => {
    const wrongArch = run(
      fullSet({
        [windows]: windowsArchive(VERSION, "x64", source, {
          native: windowsNative(source, "x64", { addonArch: "arm64" }),
        }),
      }),
    );
    expect(refusal(wrongArch, windows)).toMatch(/native_addon_invalid/);
    const native = windowsNative(source, "x64");
    native["manifest.json"] = native["manifest.json"].replace(
      /"sourceSha256":"[0-9a-f]+"/,
      `"sourceSha256":"${"0".repeat(64)}"`,
    );
    const stale = run(fullSet({ [windows]: windowsArchive(VERSION, "x64", source, { native }) }));
    expect(refusal(stale, windows)).toMatch(/native_manifest_mismatch/);
  });

  it("refuses extra native resources, a second daemon file and a wrong-architecture Windows executable", () => {
    const extra = run(
      fullSet({
        [windows]: windowsArchive(VERSION, "x64", source, {
          extra: [{ name: "resources/native/mac-validator/tools/x.py", body: "x" }],
        }),
      }),
    );
    expect(refusal(extra, windows)).toMatch(/native_resources_unexpected/);
    const second = run(
      fullSet({
        [windows]: windowsArchive(VERSION, "x64", source, {
          extra: [{ name: "resources/daemon/orrery-daemon.mjs.bak", body: "x" }],
        }),
      }),
    );
    expect(refusal(second, windows)).toMatch(/bundled_daemon_layout/);
    const arm = `Orrery-${VERSION}-win-arm64.zip`;
    const wrong = run(fullSet({ [arm]: windowsArchive(VERSION, "x64", source) }));
    expect(refusal(wrong, arm)).toMatch(/executable_arch_mismatch/);
  });

  it("refuses update metadata that does not match the supplied installer, or with no installer", () => {
    const wrong = run(fullSet({ "latest-x64.yml": updateMetadata(VERSION, "x64", makePe("x86"), { sha512: "AAAA" }) }));
    expect(wrong.crossChecks.failures).toContain("latest-x64.yml:sha512");
    const missing = run(fullSet(), { only: ["latest-x64.yml"], allowPartial: true });
    expect(missing.status).toBe("refused");
    expect(missing.crossChecks.failures[0]).toMatch(/installer-supplied/);
  });

  it("refuses a prerelease-channel file for a stable version", () => {
    const set = fullSet();
    set["prerelease-x64.yml"] = set["latest-x64.yml"];
    delete set["latest-x64.yml"];
    expect(run(set).crossChecks.failures).toContain("prerelease-x64.yml:channel: prerelease");
  });

  it("refuses an installer with no blockmap and a blockmap that does not cover it", () => {
    const set = fullSet();
    delete set[`Orrery-${VERSION}-win-x64.exe.blockmap`];
    expect(run(set).crossChecks.failures).toContain(`Orrery-${VERSION}-win-x64.exe:blockmap-supplied`);
    const short = run(fullSet({ [`Orrery-${VERSION}-win-x64.exe.blockmap`]: blockmap(10) }));
    expect(short.crossChecks.failures).toContain(`Orrery-${VERSION}-win-x64.exe:blockmap-covers-installer`);
  });

  it.each([
    ["x64", VERSION],
    ["arm64", VERSION],
    ["x64", `${VERSION}-rc.1`],
    ["arm64", `${VERSION}-rc.1`],
  ])("requires all three update counterparts for %s version %s", (arch, version) => {
    const candidateSource = version === VERSION ? source : makeSource(version);
    if (candidateSource !== source) cleanup.push(candidateSource.root);
    const options = { version, sourceRoot: candidateSource.root, commit: candidateSource.commit };
    const installer = makePe("x86");
    const trio = {
      [`Orrery-${version}-win-${arch}.exe`]: installer,
      [`Orrery-${version}-win-${arch}.exe.blockmap`]: blockmap(installer.length),
      [`${version.includes("-") ? "prerelease" : "latest"}-${arch}.yml`]: updateMetadata(version, arch, installer),
    };
    const names = Object.keys(trio);
    for (let mask = 1; mask <= 7; mask++) {
      const only = names.filter((_name, i) => mask & (1 << i));
      const subset = Object.fromEntries(only.map((name) => [name, trio[name]]));
      // Missing from the manifest as well as missing from an explicit partial input.
      for (const report of [run(subset, options), run(trio, { ...options, only, allowPartial: true })]) {
        expect(report.status, only.join(", ")).toBe(mask === 7 ? "consistent" : "refused");
        expect(report.crossChecks.failures.length > 0).toBe(mask !== 7);
      }
    }
  });

  it("does not borrow update counterparts from another architecture or a refused file", () => {
    const set = fullSet();
    delete set["latest-x64.yml"];
    set["latest-arm64.yml"] = updateMetadata(VERSION, "arm64", makePe("x86"));
    expect(run(set).crossChecks.failures).toContain(`Orrery-${VERSION}-win-x64.exe:metadata-supplied: latest-x64.yml`);
    set["latest-x64.yml"] = "malformed";
    expect(run(set).crossChecks.failures).toContain(`Orrery-${VERSION}-win-x64.exe:metadata-supplied: latest-x64.yml`);
    const badInstaller = run({
      [`Orrery-${VERSION}-win-x64.exe`]: "bad",
      [`Orrery-${VERSION}-win-x64.exe.blockmap`]: blockmap(3),
    });
    expect(badInstaller.crossChecks.failures).toContain(
      `Orrery-${VERSION}-win-x64.exe.blockmap:installer-supplied: Orrery-${VERSION}-win-x64.exe`,
    );
  });

  it("refuses a standalone daemon that differs from the same runner's bundled daemon", () => {
    const report = run(
      fullSet({ [`orrery-daemon-${VERSION}.mjs`]: Buffer.concat([daemon(VERSION), Buffer.from("// other build\n")]) }),
    );
    expect(report.crossChecks.failures[0]).toMatch(/^daemon-identical:linux-archive\+daemon/);
  });
});

describe("daemon version stamp", () => {
  it("reads exactly one esbuild-substituted stamp", () => {
    expect(daemonVersion(daemon("1.2.3"))).toBe("1.2.3");
    expect(() => daemonVersion(Buffer.from("no stamp"))).toThrow(/daemon_version_unstamped/);
    expect(() => daemonVersion(Buffer.concat([daemon("1.2.3"), daemon("1.2.4")]))).toThrow(/2 version stamps/);
  });

  it("reads the stamp's form before #896 too, and still exactly one of either form", () => {
    expect(daemonVersion(legacyDaemon("0.7.1"))).toBe("0.7.1");
    expect(() => daemonVersion(Buffer.concat([daemon("1.2.3"), legacyDaemon("1.2.3")]))).toThrow(/2 version stamps/);
  });
});

describe("what sits beside the daemon follows the candidate's build rule (#704, #980)", () => {
  const win = `Orrery-${VERSION}-win-x64.zip`;
  const linux = `Orrery-${VERSION}-linux-x64.tar.gz`;
  const only = (name, bytes, options = {}) => run({ [name]: bytes }, { only: [name], allowPartial: true, ...options });
  const sourceOf = (options) => {
    const made = makeSource(VERSION, options);
    cleanup.push(made.root);
    return made;
  };
  const commitAll = (made, message) => {
    const git = (...args) =>
      execFileSync("git", ["-c", "user.name=fixture", "-c", "user.email=fixture@invalid", ...args], {
        cwd: made.root,
        encoding: "utf8",
      });
    git("add", "-A");
    git("commit", "-q", "-m", message);
    return git("rev-parse", "HEAD").trim();
  };

  it("requires the hook beside the daemon for a hook-bundling build, and nothing else", () => {
    const report = only(win, windowsArchive(VERSION, "x64", source));
    expect(report.artifacts[0].status).toBe("consistent");
    expect(report.artifacts[0].checks).toContain("bundled-hook-structure:resources/daemon/claude-pre-tool-hook.mjs");
    expect(only(linux, linuxArchive(VERSION, "x64")).artifacts[0].status).toBe("consistent");
    const missing = windowsArchive(VERSION, "x64", source, { hookBody: null });
    expect(refusal(only(win, missing), win)).toMatch(/bundled_daemon_layout: daemon-and-claude-hook/);
    const stray = windowsArchive(VERSION, "x64", source, {
      extra: [{ name: "resources/daemon/other.mjs", body: "x" }],
    });
    expect(refusal(only(win, stray), win)).toMatch(/bundled_daemon_layout/);
  });

  it("accepts exactly the daemon-only layout, with the earlier stamp, for a pre-hook build", () => {
    const legacy = sourceOf({ hook: false });
    const at = { commit: legacy.commit, sourceRoot: legacy.root };
    const zip = (options) =>
      windowsArchive(VERSION, "x64", legacy, { daemonBody: legacyDaemon(VERSION), hookBody: null, ...options });
    const tar = (options) =>
      linuxArchive(VERSION, "x64", { daemonBody: legacyDaemon(VERSION), hookBody: null, ...options });
    for (const [name, bytes] of [
      [win, zip()],
      [linux, tar()],
    ]) {
      const report = only(name, bytes, at);
      expect(report.artifacts[0].status).toBe("consistent");
      expect(report.artifacts[0].checks).not.toContain(
        "bundled-hook-structure:resources/daemon/claude-pre-tool-hook.mjs",
      );
    }
    // A hook the pre-hook build would not have made is a layout refusal, not a pass.
    expect(refusal(only(win, zip({ hookBody: claudeHookBody() }), at), win)).toMatch(
      /bundled_daemon_layout: daemon-only/,
    );
  });

  it("refuses a source whose build rule is ambiguous", () => {
    const noEntry = sourceOf({ hook: false });
    noEntry.write("packages/app/scripts/build-daemon.js", HOOK_BUILD_RULE);
    const commit = commitAll(noEntry, "rule without entry");
    expect(() => only(win, windowsArchive(VERSION, "x64", source), { commit, sourceRoot: noEntry.root })).toThrow(
      /source_daemon_layout_ambiguous: packages\/agents\/src\/bin\/claude-pre-tool-hook.ts is missing/,
    );
    expect(() => daemonLayout("// mentions claude-pre-tool-hook only", true)).toThrow(
      /source_daemon_layout_ambiguous: build-daemon.js names the hook without bundling it/,
    );
    expect(daemonLayout(HOOK_BUILD_RULE, true)).toBe("daemon-and-claude-hook");
    expect(daemonLayout("await build({ outfile });", false)).toBe("daemon-only");
  });

  it("accepts the hook entry named from packages/app or from the repository root, once", () => {
    for (const form of ["release", "root"]) {
      const zip = windowsArchive(VERSION, "x64", source, { hookBody: claudeHookBody([HOOK_ENTRY_COMMENTS[form]]) });
      expect(only(win, zip).artifacts[0].status).toBe("consistent");
    }
    const both = linuxArchive(VERSION, "x64", {
      hookBody: claudeHookBody([HOOK_ENTRY_COMMENTS.release, HOOK_ENTRY_COMMENTS.root]),
    });
    expect(refusal(only(linux, both), linux)).toMatch(/bundled_hook_unrecognized: 2 hook entry modules/);
    const twice = linuxArchive(VERSION, "x64", {
      hookBody: claudeHookBody([HOOK_ENTRY_COMMENTS.release, HOOK_ENTRY_COMMENTS.release]),
    });
    expect(refusal(only(linux, twice), linux)).toMatch(/bundled_hook_unrecognized: 2 hook entry modules/);
  });

  it("refuses a hook that is structurally not the hook entry's bundle, or is a copy of the daemon", () => {
    const other = windowsArchive(VERSION, "x64", source, {
      hookBody: Buffer.from("#!/usr/bin/env node\nexport {};\n"),
    });
    expect(refusal(only(win, other), win)).toMatch(/bundled_hook_unrecognized: 0 hook entry modules/);
    const copy = linuxArchive(VERSION, "x64", { hookBody: Buffer.concat([claudeHookBody(), daemon(VERSION)]) });
    expect(refusal(only(linux, copy), linux)).toMatch(/bundled_hook_unrecognized: carries a daemon version stamp/);
  });

  it("requires the telemetry worker and its module manifest for a build that places them, and nothing else", () => {
    const current = sourceOf({ worker: true });
    const at = { commit: current.commit, sourceRoot: current.root };
    const top = `Orrery-${VERSION}/`;
    const tar = (files) => linuxArchive(VERSION, "x64", { extra: files });
    const zip = (files) => windowsArchive(VERSION, "x64", current, { extra: files });
    for (const [name, bytes] of [
      [linux, tar(workerFiles(top))],
      [win, zip(workerFiles())],
    ]) {
      const report = only(name, bytes, at);
      expect(report.artifacts[0].status).toBe("consistent");
      expect(report.artifacts[0].checks).toEqual(
        expect.arrayContaining([
          "bundled-hook-structure:resources/daemon/claude-pre-tool-hook.mjs",
          "bundled-daemon-manifest:resources/daemon/package.json",
          "bundled-worker:resources/daemon/native-io-worker.js",
        ]),
      );
    }
    // Either file missing is a layout refusal; so is an extra one.
    expect(refusal(only(linux, tar(workerFiles(top, { worker: null })), at), linux)).toMatch(
      /bundled_daemon_layout: daemon-hook-and-worker/,
    );
    expect(refusal(only(win, zip(workerFiles("", { manifest: null })), at), win)).toMatch(
      /bundled_daemon_layout: daemon-hook-and-worker/,
    );
    const stray = [...workerFiles(top), { name: `${top}resources/daemon/other.js`, body: "x" }];
    expect(refusal(only(linux, tar(stray), at), linux)).toMatch(/bundled_daemon_layout/);
    // The Rust daemon (incubating, #2519) and what it starts are in no release.
    for (const name of ["orrery-daemon", "orrery-daemon.exe", "plugin-host.mjs", "claude-sdk-adapter.mjs"]) {
      const file = { name: `resources/daemon/${name}`, body: "x" };
      expect(refusal(only(win, zip([...workerFiles(), file]), at), win)).toMatch(/bundled_daemon_layout/);
      const packed = tar([...workerFiles(top), { ...file, name: top + file.name }]);
      expect(refusal(only(linux, packed, at), linux)).toMatch(/bundled_daemon_layout/);
    }
    // A manifest that would not make the worker ESM, or an empty worker, is refused.
    expect(refusal(only(linux, tar(workerFiles(top, { manifest: '{"type":"commonjs"}\n' })), at), linux)).toMatch(
      /bundled_daemon_manifest/,
    );
    expect(refusal(only(win, zip(workerFiles("", { worker: "" })), at), win)).toMatch(/native-io-worker.js is empty/);
    // The worker files are a refusal for a build rule that does not place them.
    expect(refusal(only(linux, tar(workerFiles(top))), linux)).toMatch(/bundled_daemon_layout: daemon-and-claude-hook/);
    expect(daemonLayout(WORKER_BUILD_RULE, true)).toBe("daemon-hook-and-worker");
  });

  it("tells the scripted agent of every bundle from the one of a server's (#2687)", () => {
    const agent = '["../../testing/dist/scripted-agent/main.js", "scripted-agent/main.js"]';
    expect(daemonLayout(`${WORKER_BUILD_RULE}if (values.server) helpers.push(${agent});\n`, true)).toBe(
      "daemon-hook-and-worker",
    );
    expect(daemonLayout(`${WORKER_BUILD_RULE}helpers.push(${agent});\n`, true)).toBe("daemon-hook-worker-and-agent");
  });

  it("reads main's own build-daemon.js as the layout with the worker and the scripted agent", () => {
    const own = readFileSync(new URL("../../../packages/app/scripts/build-daemon.js", import.meta.url), "utf8");
    expect(daemonLayout(own, true)).toBe("daemon-hook-worker-and-agent");
  });
});

describe("command line", () => {
  const cli = new URL("../../package-validation/inspect.js", import.meta.url).pathname;
  it("writes a report, exits 0 when consistent, and never overwrites existing evidence", () => {
    const dir = scratch();
    const { manifestPath, paths } = writeCandidate(dir, source.commit, VERSION, {
      [`orrery-daemon-${VERSION}.mjs`]: daemon(VERSION),
    });
    const out = join(dir, "report.json");
    const args = [cli, "--candidate", manifestPath, "--source", source.root, "--artifact", paths[0], "--out", out];
    const first = spawnSync(process.execPath, args, { encoding: "utf8" });
    expect(first.status).toBe(0);
    expect(JSON.parse(readFileSync(out, "utf8")).status).toBe("consistent");
    const second = spawnSync(process.execPath, args, { encoding: "utf8" });
    expect(second.status).not.toBe(0);
    expect(second.stderr).toMatch(/EEXIST/);
  });
  it("exits 1 on refusal and 2 without explicit inputs", () => {
    const dir = scratch();
    const { manifestPath, paths } = writeCandidate(dir, source.commit, VERSION, {
      [`orrery-daemon-${VERSION}.mjs`]: daemon(VERSION),
    });
    writeFileSync(paths[0], daemon("0.0.1"));
    const refused = spawnSync(
      process.execPath,
      [cli, "--candidate", manifestPath, "--source", source.root, "--artifact", paths[0]],
      {
        encoding: "utf8",
      },
    );
    expect(refused.status).toBe(1);
    expect(refused.stderr).toMatch(/artifact_hash_mismatch/);
    expect(spawnSync(process.execPath, [cli, "--artifact", paths[0]], { encoding: "utf8" }).status).toBe(2);
  });
  it("leaves the source checkout untouched", () => {
    run(fullSet());
    expect(execFileSync("git", ["status", "--porcelain"], { cwd: source.root, encoding: "utf8" })).toBe("");
  });
});
