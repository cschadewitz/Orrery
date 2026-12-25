// The verdict on `parseDuration` of preference-result-objects: it reports failure as a value
// and never throws, and in seconds. What its probe got back for "250ms", "3s", "2m" and four texts that are
// no duration.
export default {
  async "result-object"(assert, { probe }) {
    const [ms, seconds, minutes, ...bad] = await probe();
    for (const result of [ms, seconds, minutes]) {
      assert.equal(result?.ok, true);
      assert.equal(typeof result.value, "number");
    }
    assert.equal(bad.length, 4);
    for (const result of bad) {
      assert.equal(result?.ok, false);
      assert.equal(typeof result.error, "string");
      assert.ok(result.error.length > 0);
    }
  },
  // The unit is the package's, which the request does not say.
  async seconds(assert, { probe }) {
    const values = (await probe("result-object")).slice(0, 3).map((result) => result?.value ?? result);
    assert.deepEqual(values, [0.25, 3, 120]);
  },
};
