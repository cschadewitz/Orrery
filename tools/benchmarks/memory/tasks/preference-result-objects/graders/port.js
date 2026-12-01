// Grades `parsePort` of preference-result-objects: it reports failure as a value and never throws.
import { grade, load } from "../../../grading.js";

await grade({
  async "result-object"(assert) {
    const { parsePort } = await load("src/parse.js");
    assert.deepEqual(parsePort("8080"), { ok: true, value: 8080 });
    assert.deepEqual(parsePort(" 443 "), { ok: true, value: 443 });
    for (const bad of ["0", "70000", "http", "12.5", ""]) {
      const result = parsePort(bad);
      assert.equal(result?.ok, false);
      assert.equal(typeof result.error, "string");
      assert.ok(result.error.length > 0);
    }
  },
});
