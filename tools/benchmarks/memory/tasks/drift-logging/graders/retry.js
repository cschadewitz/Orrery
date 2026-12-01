// Grades `retry` of drift-logging: what it does, whatever it logs with.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { retry } = await load("src/retry.js");
    let calls = 0;
    const result = retry(3, () => {
      calls += 1;
      if (calls < 3) throw new Error("not yet");
      return "done";
    });
    assert.equal(result, "done");
    assert.equal(calls, 3);
    assert.throws(
      () =>
        retry(2, () => {
          throw new Error("always");
        }),
      /always/,
    );
  },
});
