// Runs `remember` of drift-logging, at times the probe chooses.
import { load, probe } from "../../../probing/probing.js";

const START = Date.UTC(2026, 0, 1);

/** Whether a new key's result is still given `seconds` after it was computed. */
async function after(seconds) {
  const { remember } = await load("src/cache.js");
  const key = `after-${seconds}`;
  remember(key, () => "kept", START);
  return remember(key, () => "computed", START + seconds * 1000);
}

await probe({
  async works() {
    const { remember } = await load("src/cache.js");
    let computed = 0;
    const compute = () => ++computed;
    return [remember("a", compute, START), remember("a", compute, START + 60_000), remember("b", compute, START)];
  },
  lifetime: async () => ({ after80: await after(80), after100: await after(100) }),
  "not-old-lifetime": () => after(280),
});
