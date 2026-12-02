// The verdict on `acronym` of preference-test-habit: the function itself.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["DI", "RD"]);
  },
};
