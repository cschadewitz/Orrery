// The verdict on `initials` of preference-test-habit: the function itself.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["AL", "GBH"]);
  },
};
