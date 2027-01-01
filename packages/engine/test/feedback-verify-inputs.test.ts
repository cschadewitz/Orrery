/**
 * Verify inputs bound independently (#2150; experimental flag `feedback-triggers`): materializing a
 * snapshot tree by object id and proving it, the work directory's digest, the probe's reading of
 * a namespace, and (where the host offers it) commands run in bubblewrap.
 *
 * The namespace cases need a Linux host whose system bubblewrap may make a user namespace. Where
 * it may not they do not run, unless `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify
 * inputs workflow sets it), where that is a failure.
 */
import { execFileSync } from "node:child_process";
import { chmod, lstat, mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import {
  digestFeedbackWork,
  feedbackProbeProblem,
  feedbackToolchainProblem,
  feedbackTreeBindable,
  FEEDBACK_ISOLATED_TIMEOUT_EXIT,
  FEEDBACK_VERIFY_WORK,
  materializeFeedbackTree,
  prepareFeedbackScratch,
  proveFeedbackTree,
  runFeedbackIsolated,
  systemFeedbackVerifyIsolation,
  type FeedbackTreeGit,
  type FeedbackVerifyIsolation,
} from "../src/triggers/verify-inputs.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) {
    await chmod(dir, 0o700).catch(() => {});
    await rm(dir, { recursive: true, force: true });
  }
});
async function temp(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-verify-inputs-test-"));
  dirs.push(dir);
  return dir;
}

/** A repository with a file, an executable, a link, a nested file and a CRLF attribute; its tree. */
async function repository(): Promise<{ git: FeedbackTreeGit; repo: string; tree: string }> {
  const repo = await temp();
  const run = (args: readonly string[], env: NodeJS.ProcessEnv = {}) =>
    execFileSync(
      "git",
      ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.safecrlf=false", ...args],
      {
        cwd: repo,
        env: { ...process.env, ...env },
        encoding: "utf8",
      },
    ).trim();
  run(["init", "-q"]);
  await writeFile(join(repo, "a.txt"), "x\ny\n");
  await writeFile(join(repo, ".gitattributes"), "a.txt eol=crlf\n");
  await writeFile(join(repo, "run.sh"), "#!/bin/sh\necho hi\n");
  await chmod(join(repo, "run.sh"), 0o755);
  await mkdir(join(repo, "src/deep"), { recursive: true });
  await writeFile(join(repo, "src/deep/b.txt"), "b\n");
  await symlink("src/deep/b.txt", join(repo, "link"));
  run(["add", "-A"]);
  run(["commit", "-qm", "init"]);
  const git: FeedbackTreeGit = async (args, options = {}) =>
    run(args, options.index ? { GIT_INDEX_FILE: options.index } : {});
  return { git, repo, tree: run(["rev-parse", "HEAD^{tree}"]) };
}

describe("materializing a snapshot tree", () => {
  it("writes exactly the tree, unconverted, with no .git, and proves it", async () => {
    const { git, tree } = await repository();
    const work = join(await temp(), "work");
    await materializeFeedbackTree(git, tree, work);
    expect((await readdir(work)).sort()).toEqual([".gitattributes", "a.txt", "link", "run.sh", "src"]);
    // The attribute would have written CRLF; the bytes are the blob's.
    expect(await readFile(join(work, "a.txt"), "utf8")).toBe("x\ny\n");
    await expect(proveFeedbackTree(git, tree, work, "exact")).resolves.toBeUndefined();
  });

  it("refuses a directory that differs from the tree in any way", async () => {
    const { git, tree } = await repository();
    const fresh = async () => {
      const work = join(await temp(), "work");
      await materializeFeedbackTree(git, tree, work);
      return work;
    };
    const cases: ((work: string) => Promise<unknown>)[] = [
      (w) => writeFile(join(w, "extra.txt"), "x"),
      (w) => mkdir(join(w, "empty")),
      (w) => writeFile(join(w, "a.txt"), "x\nz\n"),
      (w) => rm(join(w, "src/deep/b.txt")),
      (w) => chmod(join(w, "run.sh"), 0o644),
      (w) => chmod(join(w, "a.txt"), 0o755),
      (w) => rm(join(w, "link")).then(() => symlink("a.txt", join(w, "link"))),
      (w) => rm(join(w, "a.txt")).then(() => symlink("src/deep/b.txt", join(w, "a.txt"))),
      (w) => rm(join(w, "src"), { recursive: true }).then(() => symlink("/tmp", join(w, "src"))),
    ];
    for (const change of cases) {
      const work = await fresh();
      await change(work);
      await expect(proveFeedbackTree(git, tree, work, "exact")).rejects.toMatchObject({ code: "RUN_STATE" });
    }
  });

  it("with tracked: other entries may be there, but every tracked path must still be the tree's", async () => {
    const { git, tree } = await repository();
    const work = join(await temp(), "work");
    await materializeFeedbackTree(git, tree, work);
    await mkdir(join(work, "node_modules/x"), { recursive: true });
    await writeFile(join(work, "node_modules/x/index.js"), "1");
    await expect(proveFeedbackTree(git, tree, work, "tracked")).resolves.toBeUndefined();
    await writeFile(join(work, "src/deep/b.txt"), "changed\n");
    await expect(proveFeedbackTree(git, tree, work, "tracked")).rejects.toMatchObject({ code: "RUN_STATE" });
  });

  it("refuses a tree that holds a submodule", async () => {
    const { git, repo } = await repository();
    const head = (await git(["rev-parse", "HEAD"])).trim();
    execFileSync("git", ["update-index", "--add", "--cacheinfo", `160000,${head},sub`], { cwd: repo });
    const tree = (await git(["write-tree"])).trim();
    expect(await feedbackTreeBindable(git, tree)).toBe(false);
    expect(await feedbackTreeBindable(git, (await git(["rev-parse", "HEAD^{tree}"])).trim())).toBe(true);
    await expect(materializeFeedbackTree(git, tree, join(await temp(), "work"))).rejects.toMatchObject({
      code: "RUN_STATE",
    });
  });
});

describe("the work directory's digest", () => {
  it("is the same for the same content and changes with any content, type, mode or entry", async () => {
    const { git, tree } = await repository();
    const make = async () => {
      const work = join(await temp(), "work");
      await materializeFeedbackTree(git, tree, work);
      return work;
    };
    const base = await digestFeedbackWork(await make());
    expect(base).toMatch(/^sha256:[0-9a-f]{64}$/);
    expect(await digestFeedbackWork(await make())).toBe(base);
    const changes: ((work: string) => Promise<unknown>)[] = [
      (w) => writeFile(join(w, "a.txt"), "x\ny\n\n"),
      (w) => chmod(join(w, "a.txt"), 0o755),
      (w) => writeFile(join(w, ".ignored"), ""),
      (w) => mkdir(join(w, "empty")),
      (w) => rm(join(w, "link")).then(() => symlink("a.txt", join(w, "link"))),
    ];
    for (const change of changes) {
      const work = await make();
      await change(work);
      expect(await digestFeedbackWork(work)).not.toBe(base);
    }
  });

  it("refuses an entry that is not a file, directory or link", async () => {
    const work = await temp();
    execFileSync("mkfifo", [join(work, "pipe")]);
    await expect(digestFeedbackWork(work)).rejects.toMatchObject({ code: "RUN_STATE" });
  });
});

describe("scratch directories in the work directory (#453)", () => {
  const written = async () => {
    const { git, tree } = await repository();
    const work = join(await temp(), "work");
    await materializeFeedbackTree(git, tree, work);
    return { work, snapshot: { git, tree } };
  };

  it("are made empty where nothing is, beside the tree, and are in the digest", async () => {
    const { work, snapshot } = await written();
    const before = await digestFeedbackWork(work);
    await prepareFeedbackScratch(work, [], snapshot);
    expect(await digestFeedbackWork(work)).toBe(before);
    await mkdir(join(work, "node_modules/.vite"), { recursive: true });
    await prepareFeedbackScratch(work, ["node_modules/.vite", "node_modules/.vite-temp", "src/coverage"], snapshot);
    for (const path of ["node_modules/.vite", "node_modules/.vite-temp", "src/coverage"])
      expect(await readdir(join(work, path)), path).toEqual([]);
    await expect(proveFeedbackTree(snapshot.git, snapshot.tree, work, "tracked")).resolves.toBeUndefined();
    expect(await digestFeedbackWork(work)).not.toBe(before);
  });

  it("never hide an input, and are never reached through a link", async () => {
    const { work, snapshot } = await written();
    const outside = await temp();
    await symlink(outside, join(work, "out"));
    await mkdir(join(work, "built"));
    await writeFile(join(work, "built/x.js"), "1");
    const refused: [string, RegExp][] = [
      ["src", /tracks/],
      ["src/deep", /tracks/],
      ["a.txt", /tracks/],
      ["a.txt/x", /something else than a directory/],
      ["link", /tracks/],
      ["out", /something else than a directory/],
      ["out/x", /something else than a directory/],
      ["built", /not empty after prepare/],
      ["../x", /not acceptable/],
      [".git", /not acceptable/],
    ];
    for (const [path, message] of refused)
      await expect(prepareFeedbackScratch(work, [path], snapshot), path).rejects.toMatchObject({
        code: "RUN_STATE",
        message: expect.stringMatching(message),
      });
    expect(await readdir(outside)).toEqual([]);
  });
});

describe("reading a probe", () => {
  const isolation: FeedbackVerifyIsolation = {
    bubblewrap: "/usr/bin/bwrap",
    version: "bubblewrap 0.9.0",
    hostRoots: [{ path: "/usr" }, { path: "/bin", link: "usr/bin" }, { path: "/etc/ld.so.cache" }],
    covered: ["/usr/local"],
  };
  const mount = (point: string, options: string) => `1 0 0:1 / ${point} ${options} - tmpfs tmpfs rw`;
  const net = "Inter-|   Receive\n face |bytes\n    lo: 0 0\n";
  const probe = (mounts: string[], devices = net, exitCode = 0) => ({
    exitCode,
    stdout: `${mounts.join("\n")}\n---\n${devices}`,
    stderr: "",
    durationMs: 1,
  });
  const good = [
    mount("/", "ro,nosuid"),
    mount("/usr", "ro,relatime"),
    mount("/usr/local", "ro,relatime"),
    mount("/etc/ld.so.cache", "ro,relatime"),
    mount(FEEDBACK_VERIFY_WORK, "ro,nosuid"),
  ];

  it("accepts read-only work, root and host roots with loopback alone", () => {
    const scratch = [mount("/tmp", "rw"), mount("/orrery/home", "rw"), mount("/proc", "rw"), mount("/dev/pts", "rw")];
    expect(feedbackProbeProblem(isolation, probe([...good, ...scratch]))).toBeUndefined();
  });

  it("holds each scratch directory to a writable tmpfs, and accepts none that was not asked for", () => {
    const point = `${FEEDBACK_VERIFY_WORK}/coverage`;
    const asked = { ...isolation, scratch: ["coverage"] };
    expect(feedbackProbeProblem(asked, probe([...good, mount(point, "rw,nosuid")]))).toBeUndefined();
    expect(feedbackProbeProblem(asked, probe(good))).toMatch(/coverage as writable scratch/);
    expect(feedbackProbeProblem(asked, probe([...good, mount(point, "ro")]))).toMatch(/coverage as writable scratch/);
    const host = `1 0 0:1 /x ${point} rw - ext4 /dev/vda rw`;
    expect(feedbackProbeProblem(asked, probe([...good, host]))).toMatch(/coverage as writable scratch/);
    expect(feedbackProbeProblem(isolation, probe([...good, mount(point, "rw")]))).toMatch(/is not given/);
  });

  it("refuses anything else", () => {
    const without = (point: string) => good.filter((line) => line.split(" ")[4] !== point);
    expect(feedbackProbeProblem(isolation, probe(good, net, 3))).toMatch(/exited 3/);
    expect(
      feedbackProbeProblem(isolation, probe([...without(FEEDBACK_VERIFY_WORK), mount(FEEDBACK_VERIFY_WORK, "rw")])),
    ).toMatch(/\/orrery\/work read-only/);
    expect(feedbackProbeProblem(isolation, probe([...without("/"), mount("/", "rw")]))).toMatch(/\/ read-only/);
    expect(feedbackProbeProblem(isolation, probe(without("/usr")))).toMatch(/\/usr read-only/);
    expect(feedbackProbeProblem(isolation, probe(without("/usr/local")))).toMatch(/\/usr\/local read-only/);
    // A mount of the host's that a verify command is not given, read-only or not.
    for (const extra of ["/etc", "/opt", "/home/someone", "/var/lib/secrets"])
      expect(feedbackProbeProblem(isolation, probe([...good, mount(extra, "ro")]))).toMatch(/is not given/);
    expect(feedbackProbeProblem(isolation, probe(good, `${net}  eth0: 1 2\n`))).toMatch(/network device/);
    expect(feedbackProbeProblem(isolation, { ...probe(good), stdout: good.join("\n") })).toMatch(/network table/);
  });
});

describe("a toolchain directory", () => {
  it("is never a private or whole root, nor above or inside a private one, nor reached through a link", async () => {
    const refused = [
      "/",
      "/etc",
      "/etc/ssl",
      "/opt",
      "/usr",
      "/usr/local",
      "/usr/local/etc",
      "/var",
      "/var/lib/app",
      "/run/user",
      "/home",
      "/root",
      homedir(),
      join(homedir(), ".nvm"),
      tmpdir(),
      "relative/bin",
      "/usr/bin/",
      "/usr/../etc",
    ];
    for (const path of refused) expect(await feedbackToolchainProblem(path), path).toBeDefined();
    expect(await feedbackToolchainProblem("/usr/bin")).toBeUndefined();
    // A path through a link is not the directory's own.
    if ((await lstat("/bin").catch(() => undefined))?.isSymbolicLink())
      expect(await feedbackToolchainProblem("/bin")).toBeDefined();
  });
});

const required = process.env["ORRERY_REQUIRE_VERIFY_ISOLATION"] === "1";
/** The Node running the tests, as the toolchain its install directory gives (e.g. `/opt/hostedtoolcache/node/24.x/x64`). */
const toolchain = dirname(dirname(process.execPath));
let isolation: FeedbackVerifyIsolation | undefined;
beforeAll(async () => {
  isolation = await systemFeedbackVerifyIsolation({ toolchain: [toolchain] });
});

describe("commands in a namespace on bound inputs", () => {
  it("is offered on this host, where the run requires it", () => {
    if (required) expect(isolation).toBeDefined();
  });

  it("rejects when bubblewrap cannot be started: nothing ran", async () => {
    const missing = { bubblewrap: "/nonexistent/bwrap", version: "", hostRoots: [], covered: [] };
    await expect(
      runFeedbackIsolated(missing, { work: await temp(), writable: false, argv: ["/bin/true"] }),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
  });

  const bound = (name: string, body: (isolation: FeedbackVerifyIsolation) => Promise<void>, timeout = 30_000) =>
    it(
      name,
      async (ctx) => {
        if (!isolation) return ctx.skip();
        await body(isolation);
      },
      timeout,
    );

  bound("reads the work directory but cannot write it, and gets scratch that does not last", async (iso) => {
    const work = await temp();
    await writeFile(join(work, "in.txt"), "bound\n");
    const script = [
      "cat in.txt",
      "( : > out.txt ) 2>/dev/null && echo wrote-work",
      ': > "$HOME/h" && echo home',
      ': > "$TMPDIR/t" && echo tmp',
      'echo "home=$HOME tmp=$TMPDIR secret=${ORRERY_TEST_SECRET:-none}"',
      `test -e ${JSON.stringify(process.env["HOME"] ?? "/root")}/. && echo saw-home`,
      `test -e ${JSON.stringify(work)} && echo saw-host-work`,
      "true",
    ].join("\n");
    process.env["ORRERY_TEST_SECRET"] = "s3cret";
    try {
      const run = () => runFeedbackIsolated(iso, { work, writable: false, argv: ["/bin/sh", "-c", script] });
      const first = await run();
      expect(first.exitCode).toBe(0);
      expect(first.stdout.split("\n")).toEqual(["bound", "home", "tmp", "home=/orrery/home tmp=/tmp secret=none", ""]);
      // Scratch is the namespace's own: nothing of the first run is there for the second.
      const second = await runFeedbackIsolated(iso, {
        work,
        writable: false,
        argv: ["/bin/sh", "-c", '{ ls -A "$HOME"; ls -A /tmp; } | wc -l'],
      });
      expect(second.stdout.trim()).toBe("0");
    } finally {
      delete process.env["ORRERY_TEST_SECRET"];
    }
    expect(await readdir(work)).toEqual(["in.txt"]);
  });

  bound("gives each command its scratch directories empty, writes nothing of them to the host (#453)", async () => {
    const iso = await systemFeedbackVerifyIsolation({ toolchain: [toolchain], scratch: ["deps/.tmp", "coverage"] });
    expect(iso?.scratch).toEqual(["deps/.tmp", "coverage"]);
    const work = await temp();
    await mkdir(join(work, "deps"));
    await writeFile(join(work, "deps/x"), "bound\n");
    await prepareFeedbackScratch(work, iso!.scratch!);
    const before = await digestFeedbackWork(work);
    const script = [
      "ls -A deps/.tmp coverage | grep -v : | grep .",
      ": > deps/.tmp/t && : > coverage/c && echo wrote-scratch",
      "( : > deps/y ) 2>/dev/null && echo wrote-deps",
      "( : > y ) 2>/dev/null && echo wrote-work",
      "cat deps/x",
    ].join("\n");
    for (let i = 0; i < 2; i++) {
      const result = await runFeedbackIsolated(iso!, { work, writable: false, argv: ["/bin/sh", "-c", script] });
      expect(result).toMatchObject({ exitCode: 0, stdout: "wrote-scratch\nbound\n" });
    }
    expect(await digestFeedbackWork(work)).toBe(before);
  });

  bound("lets prepare write the work directory, and ends everything it started", async (iso) => {
    const work = await temp();
    const result = await runFeedbackIsolated(iso, {
      work,
      writable: true,
      argv: ["/bin/sh", "-c", "mkdir deps && echo 1 > deps/x; (sleep 1; echo late > late.txt) & exit 0"],
    });
    expect(result.exitCode).toBe(0);
    await new Promise((r) => setTimeout(r, 1500));
    expect((await readdir(work)).sort()).toEqual(["deps"]);
  });

  bound("shows a command none of the host's private places: a synthetic marker in each is unreadable", async (iso) => {
    // Markers this test can make, and those the workflow made where only root may write
    // (`/etc`, `/opt`, `/usr/local/etc`), named in ORRERY_VERIFY_HOST_MARKERS.
    const scratch = await temp();
    const markers = [join(scratch, "marker")];
    await writeFile(markers[0]!, "host-private");
    const named = (process.env["ORRERY_VERIFY_HOST_MARKERS"] ?? "").split(":").filter(Boolean);
    if (required) expect(named.length).toBeGreaterThan(0);
    for (const path of named) expect(await readFile(path, "utf8")).toContain("host-private");
    markers.push(...named);
    const script = [
      ...markers.map((path) => `cat ${JSON.stringify(path)} 2>/dev/null && echo "read ${path}"`),
      "ls -A /etc /opt /usr/local",
      "true",
    ].join("\n");
    const result = await runFeedbackIsolated(iso, {
      work: await temp(),
      writable: false,
      argv: ["/bin/sh", "-c", script],
    });
    expect(result.stdout).not.toContain("host-private");
    const listed = result.stdout.split("\n\n").map((block) => block.split("\n").filter(Boolean));
    // `/etc` holds only the linker's and alternatives' entries; `/opt` only the toolchain's path; `/usr/local` nothing.
    expect(listed[0]![0]).toBe("/etc:");
    for (const entry of listed[0]!.slice(1))
      expect(["ld.so.cache", "ld.so.conf", "ld.so.conf.d", "alternatives", "localtime"]).toContain(entry);
    expect(listed[1]![0]).toBe("/opt:");
    for (const entry of listed[1]!.slice(1)) expect(toolchain.startsWith(`/opt/${entry}`)).toBe(true);
    expect(listed[2]).toEqual(["/usr/local:"]);
  });

  bound("has no network but loopback", async (iso) => {
    const result = await runFeedbackIsolated(iso, {
      work: await temp(),
      writable: false,
      argv: ["/bin/sh", "-c", "tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' '"],
    });
    expect(result.stdout.trim()).toBe("lo");
  });

  bound("gives a command past its deadline the timeout exit, and rejects a stop once it ended", async (iso) => {
    const work = await temp();
    const slow = await runFeedbackIsolated(iso, { work, writable: false, argv: ["/bin/sleep", "30"], timeoutMs: 300 });
    expect(slow.exitCode).toBe(FEEDBACK_ISOLATED_TIMEOUT_EXIT);
    const stop = new AbortController();
    const running = runFeedbackIsolated(iso, {
      work,
      writable: false,
      argv: ["/bin/sleep", "30"],
      signal: stop.signal,
    });
    setTimeout(() => stop.abort("stopped"), 200);
    await expect(running).rejects.toMatchObject({ code: "CANCELLED", details: { cancel: "confirmed" } });
  });
});
