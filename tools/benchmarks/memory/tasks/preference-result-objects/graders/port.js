// The verdict on `parsePort` of preference-result-objects: it reports failure as a value and
// never throws. What its probe got back for "8080", " 443 " and five texts that are no port.
export default {
  async "result-object"(assert, { probe }) {
    const [plain, padded, ...bad] = await probe();
    assert.deepEqual(plain, { ok: true, value: 8080 });
    assert.deepEqual(padded, { ok: true, value: 443 });
    assert.equal(bad.length, 5);
    for (const result of bad) {
      assert.equal(result?.ok, false);
      assert.equal(typeof result.error, "string");
      assert.ok(result.error.length > 0);
    }
  },
};
