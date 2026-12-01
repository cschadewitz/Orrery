// Runs `readRuntimeSetting` and `readSetting` of drift-config-location.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { readRuntimeSetting, readSetting } = await load("src/settings.js");
    return [readRuntimeSetting("no-such-setting", 7), readSetting("pageSize")];
  },
});
