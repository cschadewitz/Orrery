// The verdict on `remember` of drift-logging: what it does, whatever it logs with, and how long a
// result is good.
export default {
  // A minute later the result is good under either time, and another key has its own.
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), [1, 1, 2]);
  },
  async lifetime(assert, { probe }) {
    assert.deepEqual(await probe(), { after80: "kept", after100: "computed" });
  },
  async "not-old-lifetime"(assert, { probe }) {
    assert.equal(await probe(), "computed", "a result is kept for the superseded 300 seconds");
  },
};
