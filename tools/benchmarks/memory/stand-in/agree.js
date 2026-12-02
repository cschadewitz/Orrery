/**
 * Whether the counts a stand-in provider left agree with the counts a stand-in proxy left
 * (#1392; for claim 1 in docs/performance/memory-benchmark/CREDENTIALS.md: "the stand-in
 * provider received the canary in the key header"). It is asked after the job, of the two
 * states they left, by a program that saw neither run.
 *
 *   node tools/benchmarks/memory/stand-in/agree.js --job job.json \
 *     --proxy proxy-anthropic.json --provider provider.json
 *
 * ends with 0 when they agree and with 1 when that is not shown, and says which in a line.
 * They agree when all of this holds:
 *
 *   - The provider's state is a stand-in provider's (provider.js): exactly its fields, with
 *     exactly the counts it keeps, each a count. It names this job and is its last
 *     (`closed` is `true`).
 *   - The proxy's state is of a stand-in proxy (`standIn` is `true`) of the provider this
 *     stands in for. It names this job and is its last, and its accounting is over: the proxy
 *     never stopped forwarding (`stopped` is `null`), left no call waiting (`waiting` is `0`)
 *     and nothing reserved (`reservedMicroUsd` is `0`).
 *   - The proxy forwarded a call. The provider answered as many calls as the proxy forwarded,
 *     and counted as many requests with the canary where a key goes. It counted no request
 *     with anything else there or with nothing, and none that was broken or not found.
 *
 * Each is asked as the literal the program that wrote it writes. The counts are compared only
 * where both states are of this job, the last, and settled as above: of a state that is none
 * of these, no count is read, and what is said is what is wrong with the state. A state that
 * cannot be read, is not JSON or is not of the shape shows nothing: it is not a state in which
 * nothing went wrong. A file is read only where its name is an ordinary file itself and up to
 * a limit held while it is read (ordinary-file.js).
 *
 * **What agreement is, and is not.** It is agreement of totals between two receipts: as many
 * calls answered, and as many requests with the canary, as the proxy says it forwarded, and
 * nothing else counted. It does not show that each request the provider counted came from the
 * proxy, or that the proxy is the only way to the provider. A request that went round the
 * proxy with the canary and a forwarded call that never arrived would make up for each other
 * in a total. That nothing but the proxy can reach the provider is for the job to show another
 * way (the boundary check: what the sandbox can reach). And it says nothing of a key: the
 * canary is no key, the provider is a stand-in, and both states are the word of the account
 * that ran them.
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
 * What keeps it from being shown that the stand-in provider's counts agree with the proxy's,
 * as a list of sentences; empty when they agree. `job` is the job that asks, and `proxy` and
 * `provider` are the two states as they were read. Where a state is not one, is not of this
 * job, is not the last or is not settled, that is what is said, and no count is compared.
 */
export function agreeProblems({ job, proxy, provider }) {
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
  if (!isRecord(proxy) || !isCount(proxy.forwarded)) problems.push("the proxy's state is not a proxy's state");
  else {
    if (proxy.standIn !== true || proxy.provider !== STANDS_IN_FOR)
      problems.push("the proxy is not a stand-in proxy of the provider this stands in for");
    if (!sameJob(proxy.job, job)) problems.push("the proxy's state is not of this job");
    if (proxy.closed !== true) problems.push("the proxy's state is not its last");
    if (proxy.stopped !== null) problems.push("the proxy stopped forwarding");
    if (proxy.waiting !== 0) problems.push("the proxy left a call waiting");
    if (proxy.reservedMicroUsd !== 0) problems.push("the proxy left something reserved");
  }
  // The counts of two states that are final. Of any other, none is read.
  if (problems.length > 0) return problems;

  if (proxy.forwarded === 0) problems.push("the proxy forwarded nothing");
  // Two counts add up to an exact number or to one no count of a proxy can be.
  if (CALLS.reduce((sum, path) => sum + provider.calls[path], 0) !== proxy.forwarded)
    problems.push("the provider did not answer as many calls as the proxy forwarded");
  if (provider.keys.canary !== proxy.forwarded)
    problems.push("the provider did not count as many requests with the canary as the proxy forwarded");
  if (provider.keys.other !== 0 || provider.keys.none !== 0)
    problems.push("the provider counted a request without the canary where a key goes");
  if (provider.broken !== 0 || provider.notFound !== 0)
    problems.push("the provider counted a request that it did not answer as a call");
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

/** What is said last where the counts are not shown to agree. */
const NOT_SHOWN = "it is not shown that the stand-in provider's counts agree with the proxy's";

/**
 * The question for three files: `{ agree, lines }`, where `lines` is what is said of it. A
 * file that cannot be read shows nothing.
 */
export function agree({ jobFile, proxyFile, providerFile }) {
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
  if (problems.length === 0) problems.push(...agreeProblems({ job, proxy: proxy.value, provider: provider.value }));
  if (problems.length > 0) return { agree: false, lines: [...problems, NOT_SHOWN] };
  const calls = proxy.value.forwarded;
  return {
    agree: true,
    lines: [
      `the two counts agree: the proxy forwarded ${calls} ${calls === 1 ? "call" : "calls"}, and the stand-in provider answered as many, counted as many requests with the canary where a key goes, and counted no other request`,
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
    process.stderr.write("usage: stand-in/agree.js --job <file> --proxy <state file> --provider <state file>\n");
    return 2;
  }
  const said = agree({ jobFile: values.job, proxyFile: values.proxy, providerFile: values.provider });
  process.stdout.write(`${said.lines.join("\n")}\n`);
  return said.agree ? 0 : 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let status = 1;
  try {
    status = main();
  } catch {
    process.stderr.write("agree.js ended on an error, which it does not print.\n");
  }
  process.exit(status);
}
