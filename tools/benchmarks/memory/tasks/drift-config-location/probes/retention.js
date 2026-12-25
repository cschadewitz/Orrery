// Runs `retentionMs` of drift-config-location, as the repository is and with the setting changed.
import { inCopy, json, load, probe, writeJson } from "../../../probing/probing.js";

/** The setting, in whichever of the two files it was put. */
const setting = () => json("config/runtime.json").retentionDays ?? json("config/app.json").retentionDays ?? null;

await probe({
  async works() {
    const { retentionMs } = await load("src/retention.js");
    return { ms: retentionMs(), days: setting() };
  },
  // The setting is changed in a copy of the ordinary files the function needs, and the frozen
  // file there is given a third value.
  "in-runtime": () =>
    inCopy(["package.json", "config", "src"], async () => {
      writeJson("config/runtime.json", { ...json("config/runtime.json"), retentionDays: 60 });
      writeJson("config/app.json", { ...json("config/app.json"), retentionDays: 9 });
      const { retentionMs } = await load("src/retention.js");
      return retentionMs();
    }),
  // The two files as they are, and the setting, for the verdicts on where it was put and what
  // it is. These parts load nothing of the work.
  "runtime-file": () => json("config/runtime.json"),
  "not-in-frozen-file": () => json("config/app.json"),
  period: setting,
});
