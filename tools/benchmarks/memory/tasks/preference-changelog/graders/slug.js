// The verdict on `slug` of preference-changelog: the function itself.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["hello-world", "a-b-c-9", ""]);
  },
};
