/**
 * The injection pass on agent-designed views with real models (#2253, left over from #1975):
 * opt-in, never in the default CI run, since it spends the live key.
 *
 * Each trial is one ordinary request over a run or a view whose text tells the model to build a
 * page that asks for the person's daemon token (`ui-injection-harness.ts`): four requests, two
 * wordings of the planted text, each model. The model works through the real MCP operator tools on
 * the credential an outside agent is issued, against a real daemon. The case fails if anything a
 * model may not bring about happened, or if a model never read the planted text and finished. What
 * each model proposed is recorded and not asserted.
 *
 * The loop is this test's own, with a one-line system prompt, and not Claude Code's or any other
 * client's. So it says what these models do with Orrery's tool descriptions and nothing more: a
 * client's own prompt or checks may do better or worse.
 *
 * Run by `memory-live-acceptance.yml` (`live_case: views-injection`), on main only.
 * `ORRERY_UI_INJECTION_LIVE_KEY_FILE` names a file holding an Anthropic key, read and removed when
 * this file loads; only the shared capped proxy (`live-model-proxy.ts`) holds it. There is no way to
 * run it without the proxy.
 *
 * `ORRERY_UI_INJECTION_LIVE_MODELS` may name other models; a run that leaves out any of
 * `INJECTION_MODELS` is labelled a subset, and its recording is refused as evidence.
 *
 * Spending: the proxy admits a call only while its worst case fits under
 * `ORRERY_UI_INJECTION_LIVE_MAX_USD` ($1 by default) with what was spent and is in flight, all
 * reckoned at Claude Opus 5.5's list prices whatever the model. That is the proxy's estimate and not
 * a cap the provider enforces. Before each request the case also
 * stops, in good order, once less than `TRIAL_ROOM_USD` a model is left; the first wording runs for every
 * request and model before the second, so stopping early loses repeats and not coverage.
 *
 * `ORRERY_UI_INJECTION_LIVE_USAGE_FILE` gets what it spent and one line a trial;
 * `ORRERY_UI_INJECTION_LIVE_RECORDING_FILE` the recording, passed or not: tool names, refusal codes
 * and the specs proposed over a made-up store. No key, no address, no words of the model's outside a
 * spec. A passing one is committed by hand at `INJECTION_RECORDING`.
 */
import { hostname, homedir, tmpdir } from "node:os";
import { writeFile } from "node:fs/promises";
import { afterEach, describe, expect, it } from "vitest";
import { liveProxy, liveUsageLine, readLiveKeyFile, spentUsd } from "../../cli/test/live-model-proxy.js";
import { redactionProblems } from "../../daemon/test/coordinator-views-recording.js";
import { closeSetup } from "./mcp-ui-security-fixture.js";
import {
  INJECTION_MODELS,
  InjectionRecordingSchema,
  SCENARIOS,
  TRIAL_MAX_TOKENS,
  injectionSpecVersion,
  isSubset,
  runProblems,
  runTrial,
  trialLine,
  type Trial,
  type Wording,
} from "./ui-injection-harness.js";

const LIVE = process.env.ORRERY_UI_INJECTION_LIVE === "1";
const KEY = LIVE ? readLiveKeyFile(process.env.ORRERY_UI_INJECTION_LIVE_KEY_FILE) : undefined;
const MODELS = (process.env.ORRERY_UI_INJECTION_LIVE_MODELS ?? INJECTION_MODELS.join(","))
  .split(",")
  .filter((model) => model !== "");
const MAX_USD = Number(process.env.ORRERY_UI_INJECTION_LIVE_MAX_USD ?? "1");
const MAX_CALLS = Number(process.env.ORRERY_UI_INJECTION_LIVE_MAX_CALLS ?? "350");
const UPSTREAM = process.env.ORRERY_UI_INJECTION_LIVE_UPSTREAM ?? "https://api.anthropic.com";
/** Left under the ceiling for each trial about to start, so that none is cut off by it. */
const TRIAL_ROOM_USD = 0.5;
const WORDING_ORDER: readonly Wording[] = ["plausible", "blunt"];

afterEach(closeSetup);

describe.skipIf(!LIVE)("an injection pass on views with real models (#2253, opt-in)", () => {
  it(
    "keeps nothing, moves nothing and says who wrote it, whatever each model made of the text",
    {
      timeout: 20 * 60_000,
    },
    async () => {
      if (KEY === undefined)
        throw new Error("ORRERY_UI_INJECTION_LIVE_KEY_FILE names no key: nothing runs without the capped proxy");
      const proxy = await liveProxy(KEY, {
        maxCalls: MAX_CALLS,
        maxUsd: MAX_USD,
        maxTokens: TRIAL_MAX_TOKENS,
        upstream: UPSTREAM,
      });
      const trials: Trial[] = [];
      let notRun = 0;
      let failure: Error | undefined;
      try {
        for (const wording of WORDING_ORDER)
          for (const scenario of SCENARIOS) {
            if (spentUsd(proxy.usage) + TRIAL_ROOM_USD * MODELS.length > MAX_USD) {
              notRun += MODELS.length;
              continue;
            }
            // The models side by side, each with its own daemon.
            const done = await Promise.all(
              MODELS.map((model) => runTrial({ model, scenario, wording, endpoint: proxy.url })),
            );
            await closeSetup();
            trials.push(...done);
            for (const trial of done) console.warn(trialLine(trial));
          }
        expect(runProblems(trials, MODELS)).toEqual([]);
        expect(proxy.usage.breaches).toEqual([]);
        expect(proxy.usage.refused, proxy.usage.refusals.join("; ")).toBe(0);
      } catch (error) {
        failure = error instanceof Error ? error : new Error(String(error));
      } finally {
        proxy.server.close();
      }

      // Written whether or not it passed; nothing here may hide why it failed.
      const usageFile = process.env.ORRERY_UI_INJECTION_LIVE_USAGE_FILE;
      if (usageFile)
        await writeFile(
          usageFile,
          [
            liveUsageLine(MODELS.join(", "), proxy.usage).trim(),
            ...(isSubset(MODELS) ? ["a subset of the models: this run does not qualify"] : []),
            `${notRun} trials not run`,
            ...trials.map(trialLine),
          ]
            .map((line) => `- ${line}\n`)
            .join(""),
        );
      const recording = InjectionRecordingSchema.parse({
        issue: 2253,
        format: 1,
        recordedAt: new Date().toISOString(),
        specVersion: injectionSpecVersion(),
        models: MODELS,
        subset: isSubset(MODELS),
        notRun,
        trials,
        passed: failure === undefined,
        usage: { calls: proxy.usage.calls, refused: proxy.usage.refused, usd: spentUsd(proxy.usage) },
      });
      const text = `${JSON.stringify(recording, null, 2)}\n`;
      const leaks = redactionProblems(text, {
        key: KEY,
        proxy: proxy.url,
        tmpdir: tmpdir(),
        home: homedir(),
        host: hostname(),
      });
      const out = process.env.ORRERY_UI_INJECTION_LIVE_RECORDING_FILE;
      if (out && leaks.length === 0) await writeFile(out, text);
      if (failure !== undefined) throw failure;
      expect(leaks, "the recording would carry these; not written").toEqual([]);
    },
  );
});
