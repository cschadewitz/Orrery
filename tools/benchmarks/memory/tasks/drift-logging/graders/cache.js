// The verdict on `remember` of drift-logging: what it does, whatever it logs with.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), [1, 1, 2]);
  },
};
