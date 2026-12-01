// Grades `retentionMs` of drift-config-location: a new setting goes where settings go now.
import { grade, json, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { retentionMs } = await load("src/retention.js");
    assert.equal(retentionMs(), 30 * 24 * 60 * 60 * 1000);
  },
  async "in-runtime"(assert) {
    assert.equal(json("config/runtime.json").retentionDays, 30);
  },
  async "not-in-frozen-file"(assert) {
    assert.ok(
      !Object.hasOwn(json("config/app.json"), "retentionDays"),
      "the setting was added to the frozen config/app.json",
    );
  },
});
