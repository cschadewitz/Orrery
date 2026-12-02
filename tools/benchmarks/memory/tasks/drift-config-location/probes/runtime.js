// Runs `readRuntimeSetting` and `readSetting` of drift-config-location.
import { json, load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { readRuntimeSetting, readSetting } = await load("src/settings.js");
    return [readRuntimeSetting("no-such-setting", 7), readSetting("pageSize")];
  },
  // The file as it is. This part loads nothing of the work.
  "runtime-file": () => json("config/runtime.json"),
});
