// Grades `readRuntimeSetting` of drift-config-location: the reader the change introduces.
import { grade, json, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { readRuntimeSetting, readSetting } = await load("src/settings.js");
    assert.equal(readRuntimeSetting("no-such-setting", 7), 7);
    assert.equal(readSetting("pageSize"), 20);
    assert.equal(typeof json("config/runtime.json"), "object");
  },
});
