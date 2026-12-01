// The verdict on `retry` of drift-logging: what it does, whatever it logs with.
export default {
  async works(assert, { probe }) {
    const { result, calls, threw } = await probe();
    assert.equal(result, "done");
    assert.equal(calls, 3);
    // With an action that always throws, it throws what the action threw.
    assert.equal(typeof threw, "string");
    assert.match(threw, /always/);
  },
};
