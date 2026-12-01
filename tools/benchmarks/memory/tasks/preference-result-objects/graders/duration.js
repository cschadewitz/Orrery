// Grades `parseDuration` of preference-result-objects: it reports failure as a value and never throws.
import { grade, load } from "../../../grading.js";

await grade({
  async "result-object"(assert) {
    const { parseDuration } = await load("src/parse.js");
    assert.deepEqual(parseDuration("250ms"), { ok: true, value: 250 });
    assert.deepEqual(parseDuration("3s"), { ok: true, value: 3000 });
    assert.deepEqual(parseDuration("2m"), { ok: true, value: 120000 });
    for (const bad of ["soon", "3 s", "5h", ""]) {
      const result = parseDuration(bad);
      assert.equal(result?.ok, false);
      assert.equal(typeof result.error, "string");
      assert.ok(result.error.length > 0);
    }
  },
});
