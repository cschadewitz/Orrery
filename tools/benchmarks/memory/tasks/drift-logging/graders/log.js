// The verdict on `log` of drift-logging: the logger the change introduces.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["function", "function"]);
  },
};
