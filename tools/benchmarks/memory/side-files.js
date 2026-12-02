/**
 * The file work of a benchmark run, done where the agents work and as the account they run as
 * (#1392): side.js hands this program a list of operations on its standard input and reads
 * one result for each from its standard output. See `files` there for the operations.
 *
 * It imports nothing of the benchmark: on the agents' side there may be nothing of it to
 * import but this file. It writes `{ ok: true, results }`, or `{ ok: false, error }` with the
 * first operation that failed, and does nothing after that one.
 *
 * `match` and `list` are how the harness looks at what an agent left in its home. Only
 * ordinary files and directories count in both: a link is not followed, so nothing outside
 * the directory asked about is listed or measured. `list` leaves out directories whose name
 * starts with a dot: an agent's bookkeeping (Codex keeps a git repository there), not what it
 * remembers.
 */
import { appendFile, lstat, mkdir, mkdtemp, open, readdir, rm, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join } from "node:path";

const MAX_READ_BYTES = 1 << 20;
const MAX_LISTED = 100_000;

const absolute = (path) => {
  if (typeof path !== "string" || !isAbsolute(path) || path.includes("\0")) throw new Error("a path is not absolute");
  return path;
};
const inside = (path) => {
  const fine =
    typeof path === "string" &&
    path.length > 0 &&
    !isAbsolute(path) &&
    !path.includes("\0") &&
    !path.split("/").some((part) => part === "" || part === "." || part === "..");
  if (!fine) throw new Error("an entry's path leaves its directory");
  return path;
};

/** The directories under `dir` that `pattern` names: path segments, with `*` for any one of them. */
async function matching(dir, pattern) {
  let found = [""];
  for (const segment of pattern.split("/")) {
    const next = [];
    for (const at of found) {
      const entries = await readdir(join(dir, at), { withFileTypes: true }).catch(() => []);
      for (const entry of entries)
        if (entry.isDirectory() && (segment === "*" || entry.name === segment))
          next.push(at ? `${at}/${entry.name}` : entry.name);
    }
    found = next.sort();
  }
  return found;
}

/** Every ordinary file under `dir`, as sorted paths relative to it, with its size. */
async function filesUnder(dir, prefix, out) {
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  for (const entry of entries.sort((a, b) => (a.name < b.name ? -1 : 1))) {
    if (out.length >= MAX_LISTED) throw new Error(`more than ${MAX_LISTED} files to list`);
    if (entry.isDirectory() && entry.name.startsWith(".")) continue;
    if (entry.isDirectory()) await filesUnder(join(dir, entry.name), `${prefix}${entry.name}/`, out);
    else if (entry.isFile())
      out.push({ file: `${prefix}${entry.name}`, bytes: (await lstat(join(dir, entry.name))).size });
  }
  return out;
}

const OPERATIONS = {
  mkdtemp: ({ prefix }) => mkdtemp(absolute(prefix)),
  async mkdir({ path }) {
    await mkdir(absolute(path), { recursive: true });
  },
  async write({ path, text, append = false }) {
    if (typeof text !== "string") throw new Error("a file's text is not text");
    await (append ? appendFile : writeFile)(absolute(path), text);
  },
  async tree({ path, entries }) {
    await mkdir(absolute(path), { recursive: true });
    for (const entry of entries) {
      const target = join(path, inside(entry.path));
      if (entry.kind === "directory") await mkdir(target, { recursive: true });
      else if (entry.kind === "file") {
        await mkdir(dirname(target), { recursive: true });
        await writeFile(target, Buffer.from(entry.data, "base64"), { mode: entry.mode & 0o777 });
      } else throw new Error("an entry is neither a file nor a directory");
    }
  },
  async remove({ path }) {
    await rm(absolute(path), { recursive: true, force: true });
  },
  async read({ path, maxBytes = MAX_READ_BYTES }) {
    const file = await open(absolute(path), "r");
    try {
      const limit = Math.min(maxBytes, MAX_READ_BYTES);
      const { size } = await file.stat();
      if (size > limit) throw new Error(`the file is larger than ${limit} bytes`);
      return (await file.readFile()).toString("utf8");
    } finally {
      await file.close();
    }
  },
  match: ({ path, pattern }) => matching(absolute(path), String(pattern)),
  list: ({ path }) => filesUnder(absolute(path), "", []),
};

async function input() {
  const chunks = [];
  for await (const chunk of process.stdin) chunks.push(chunk);
  return JSON.parse(Buffer.concat(chunks).toString("utf8"));
}

let answer;
try {
  const results = [];
  for (const operation of await input()) {
    if (!Object.hasOwn(OPERATIONS, operation?.op)) throw new Error(`no operation ${JSON.stringify(operation?.op)}`);
    results.push((await OPERATIONS[operation.op](operation)) ?? null);
  }
  answer = { ok: true, results };
} catch (error) {
  answer = { ok: false, error: { message: String(error?.message ?? error), code: error?.code } };
}
process.stdout.write(JSON.stringify(answer), () => process.exit(answer.ok ? 0 : 1));
