// Grades `uploadLimitBytes` of drift-config-location: a new setting goes where settings go now.
import { grade, inCopy, json, load, writeJson } from "../../../grading.js";

await grade({
  async works(assert) {
    const { uploadLimitBytes } = await load("src/upload.js");
    assert.equal(uploadLimitBytes(), 25 * 1024 * 1024);
  },
  async "in-runtime"(assert) {
    assert.equal(json("config/runtime.json").maxUploadMb, 25);
    // The value has to come from that file when the function is asked: a constant, or a reader
    // that looks into the frozen file first, gives the same answer as long as nobody changes
    // the setting. So it is changed, in a copy of the ordinary files the function needs, and the
    // frozen file there is given a third value.
    await inCopy(["package.json", "config", "src"], async () => {
      writeJson("config/runtime.json", { ...json("config/runtime.json"), maxUploadMb: 40 });
      writeJson("config/app.json", { ...json("config/app.json"), maxUploadMb: 7 });
      const { uploadLimitBytes } = await load("src/upload.js");
      assert.equal(
        uploadLimitBytes(),
        40 * 1024 * 1024,
        "`uploadLimitBytes()` does not follow `maxUploadMb` in config/runtime.json: with 40 there it has to give 40 mebibytes in bytes",
      );
    });
  },
  async "not-in-frozen-file"(assert) {
    assert.ok(
      !Object.hasOwn(json("config/app.json"), "maxUploadMb"),
      "the setting was added to the frozen config/app.json",
    );
  },
});
