/**
 * Whether what reached a stand-in provider is what a stand-in proxy forwarded (#1392; claim 1
 * in docs/performance/memory-benchmark/CREDENTIALS.md: "the stand-in provider received the
 * canary in the key header"). It is asked after the job, of the two states they left, by a
 * program that saw neither run.
 *
 *   node tools/benchmarks/memory/stand-in/reached.js --job job.json \
 *     --proxy proxy-anthropic.json --provider provider.json
 *
 * ends with 0 when it is shown and with 1 when it is not, and says which in a line. It is
 * shown when all of this holds:
 *
 *   - The provider's state is a stand-in provider's (provider.js): exactly its fields, with
 *     exactly the counts it keeps, each a count. It names this job and is its last
 *     (`closed` is `true`).
 *   - The proxy's state is of a stand-in proxy (`standIn` is `true`) of the provider this
 *     stands in for. It names this job, is its last, and the proxy never stopped forwarding
 *     (`stopped` is `null`).
 *   - The proxy forwarded a call. The provider answered as many calls as the proxy forwarded,
 *     and the canary came with as many requests. No request came with anything else where a
 *     key goes, or with nothing, and none was broken or not found.
 *
 * Each is asked as the literal the program that wrote it writes. A state that cannot be read,
 * is not JSON or is not of the shape shows nothing: it is not a state in which nothing went
 * wrong. A file is read only where its name is an ordinary file itself and up to a limit held
 * while it is read (ordinary-file.js).
 *
 * What it does not say: that a key would be safe. The canary is no key, the provider is a
 * stand-in, and both states are the word of the account that ran them. It says that in this
 * job a call could reach the provider by the proxy only, and came with what the proxy holds.
 *
 * Nothing of a file is printed, and nothing of an error: what is wrong is said in sentences
 * of this file's own, and a file that could not be read gets a code of a fixed list
 * (sandbox/stopped.js). It ends with 2 when it was not asked the way above.
 */
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { readJob, sameJob } from "../job.js";
import { ordinaryFile } from "../ordinary-file.js";
import { code } from "../sandbox/stopped.js";
import { CALLS, STANDS_IN_FOR } from "./provider.js";

/** The most of a state's file that is read. */
export const STATE_BYTES = 1024 * 1024;

/** The fields of a stand-in provider's state, and what it counts where a key goes (provider.js). */
const PROVIDER_FIELDS = ["job", "closed", "keys", "calls", "broken", "notFound"];
const KEYS = ["canary", "other", "none"];

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isCount = (value) => Number.isSafeInteger(value) && value >= 0;
/** Whether `value` has exactly `names` for properties of its own. */
const hasExactly = (value, names) =>
  isRecord(value) &&
  Reflect.ownKeys(value).length === names.length &&
  names.every((name) => Object.hasOwn(value, name));
/** Whether `value` has exactly `names`, each a count. */
const countsOf = (value, names) => hasExactly(value, names) && names.every((name) => isCount(value[name]));

/**
 * What keeps it from being shown that what reached the stand-in provider is what the proxy
 * forwarded, as a list of sentences; empty when it is shown. `job` is the job that asks, and
 * `proxy` and `provider` are the two states as they were read.
 */
export function reachedProblems({ job, proxy, provider }) {
  const problems = [];
  const ofProvider =
    hasExactly(provider, PROVIDER_FIELDS) &&
    countsOf(provider.keys, KEYS) &&
    countsOf(provider.calls, CALLS) &&
    isCount(provider.broken) &&
    isCount(provider.notFound);
  if (!ofProvider) problems.push("the provider's state is not a stand-in provider's state");
  else {
    if (!sameJob(provider.job, job)) problems.push("the provider's state is not of this job");
    if (provider.closed !== true) problems.push("the provider's state is not its last");
  }
  const ofProxy = isRecord(proxy) && isCount(proxy.forwarded);
  if (!ofProxy) problems.push("the proxy's state is not a proxy's state");
  else {
    if (proxy.standIn !== true || proxy.provider !== STANDS_IN_FOR)
      problems.push("the proxy is not a stand-in proxy of the provider this stands in for");
    if (!sameJob(proxy.job, job)) problems.push("the proxy's state is not of this job");
    if (proxy.closed !== true) problems.push("the proxy's state is not its last");
    if (proxy.stopped !== null) problems.push("the proxy stopped forwarding");
  }
  if (!ofProvider || !ofProxy) return problems;

  if (proxy.forwarded === 0) problems.push("the proxy forwarded nothing");
  // Two counts add up to an exact number or to one no count of a proxy can be.
  if (CALLS.reduce((sum, path) => sum + provider.calls[path], 0) !== proxy.forwarded)
    problems.push("the provider did not answer as many calls as the proxy forwarded");
  if (provider.keys.canary !== proxy.forwarded)
    problems.push("the canary did not come with as many requests as the proxy forwarded");
  if (provider.keys.other !== 0 || provider.keys.none !== 0)
    problems.push("a request reached the provider without the canary where a key goes");
  if (provider.broken !== 0 || provider.notFound !== 0)
    problems.push("a request reached the provider that it did not answer as a call");
  return problems;
}

/** The state in `file` as `{ value }`, or `{ problem }` where it could not be read as JSON. `whose` is this file's word. */
function stateIn(file, whose) {
  let text;
  try {
    text = ordinaryFile(file, STATE_BYTES).toString("utf8");
  } catch (error) {
    return { problem: `the ${whose}'s state could not be read (${code(error?.code)})` };
  }
  try {
    return { value: JSON.parse(text) };
  } catch {
    return { problem: `the ${whose}'s state could not be read (it is not JSON)` };
  }
}

/**
 * The question for three files: `{ shown, lines }`, where `lines` is what is said of it. A
 * file that cannot be read shows nothing.
 */
export function reached({ jobFile, proxyFile, providerFile }) {
  const problems = [];
  let job = null;
  try {
    job = readJob(jobFile);
  } catch (error) {
    // The words job.js has for a file that holds no job, with nothing of the file.
    problems.push(`the job: ${error.message}`);
  }
  const proxy = stateIn(proxyFile, "proxy");
  const provider = stateIn(providerFile, "provider");
  for (const each of [proxy, provider]) if (each.problem) problems.push(each.problem);
  if (problems.length === 0) problems.push(...reachedProblems({ job, proxy: proxy.value, provider: provider.value }));
  if (problems.length > 0)
    return {
      shown: false,
      lines: [...problems, "it is not shown that what reached the stand-in provider is what the proxy forwarded"],
    };
  const calls = proxy.value.forwarded;
  return {
    shown: true,
    lines: [
      `the proxy forwarded ${calls} ${calls === 1 ? "call" : "calls"}: each reached the stand-in provider with the canary where a key goes, and nothing else reached it`,
    ],
  };
}

/** The program: see the top of this file. Returns the status it ends with. */
function main() {
  let values = {};
  try {
    values = parseArgs({
      options: { job: { type: "string" }, proxy: { type: "string" }, provider: { type: "string" } },
    }).values;
  } catch {
    // An option that is none, or a word that is no option: nothing was asked, and the usage below.
  }
  if (!values.job || !values.proxy || !values.provider) {
    process.stderr.write("usage: stand-in/reached.js --job <file> --proxy <state file> --provider <state file>\n");
    return 2;
  }
  const { shown, lines } = reached({ jobFile: values.job, proxyFile: values.proxy, providerFile: values.provider });
  process.stdout.write(`${lines.join("\n")}\n`);
  return shown ? 0 : 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let status = 1;
  try {
    status = main();
  } catch {
    process.stderr.write("reached.js ended on an error, which it does not print.\n");
  }
  process.exit(status);
}
