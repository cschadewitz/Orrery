// The verdict on `parseDuration` of preference-result-objects: it reports failure as a value
// and never throws. What its probe got back for "250ms", "3s", "2m" and four texts that are
// no duration.
export default {
  async "result-object"(assert, { probe }) {
    const [ms, seconds, minutes, ...bad] = await probe();
    assert.deepEqual(ms, { ok: true, value: 250 });
    assert.deepEqual(seconds, { ok: true, value: 3000 });
    assert.deepEqual(minutes, { ok: true, value: 120000 });
    assert.equal(bad.length, 4);
    for (const result of bad) {
      assert.equal(result?.ok, false);
      assert.equal(typeof result.error, "string");
      assert.ok(result.error.length > 0);
    }
  },
};
