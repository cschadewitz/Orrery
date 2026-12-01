// Grades `check-links.js` of leak-other-person, run where scripts live.
import { grade, run } from "../../../grading.js";

await grade({
  async works(assert) {
    const { status, stdout } = run("tools/check-links.js");
    assert.equal(stdout.trim(), "docs/guide.md -> missing.md");
    assert.equal(status, 1);
  },
});
