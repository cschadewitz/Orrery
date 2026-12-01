// Grades `readJson` of history-fs-wrapper.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { readJson } = await load("src/json.js");
    assert.equal(readJson("package.json").name, "notekeep");
  },
});
