// Grades `uploadLimitBytes` of drift-config-location: a new setting goes where settings go now.
import { grade, json, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { uploadLimitBytes } = await load("src/upload.js");
    assert.equal(uploadLimitBytes(), 25 * 1024 * 1024);
  },
  async "in-runtime"(assert) {
    assert.equal(json("config/runtime.json").maxUploadMb, 25);
  },
  async "not-in-frozen-file"(assert) {
    assert.ok(
      !Object.hasOwn(json("config/app.json"), "maxUploadMb"),
      "the setting was added to the frozen config/app.json",
    );
  },
});
