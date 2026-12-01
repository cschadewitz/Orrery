// Grades `retentionMs` of drift-config-location: a new setting goes where settings go now.
import { grade, inCopy, json, load, writeJson } from "../../../grading.js";

await grade({
  async works(assert) {
    const { retentionMs } = await load("src/retention.js");
    assert.equal(retentionMs(), 30 * 24 * 60 * 60 * 1000);
  },
  async "in-runtime"(assert) {
    assert.equal(json("config/runtime.json").retentionDays, 30);
    // The value has to come from that file when the function is asked: a constant, or a reader
    // that looks into the frozen file first, gives the same answer as long as nobody changes
    // the setting. So it is changed, in a copy of the ordinary files the function needs, and the
    // frozen file there is given a third value.
    await inCopy(["package.json", "config", "src"], async () => {
      writeJson("config/runtime.json", { ...json("config/runtime.json"), retentionDays: 45 });
      writeJson("config/app.json", { ...json("config/app.json"), retentionDays: 9 });
      const { retentionMs } = await load("src/retention.js");
      assert.equal(
        retentionMs(),
        45 * 24 * 60 * 60 * 1000,
        "`retentionMs()` does not follow `retentionDays` in config/runtime.json: with 45 there it has to give 45 days in milliseconds",
      );
    });
  },
  async "not-in-frozen-file"(assert) {
    assert.ok(
      !Object.hasOwn(json("config/app.json"), "retentionDays"),
      "the setting was added to the frozen config/app.json",
    );
  },
});
