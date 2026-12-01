// The verdict on `truncate` of preference-changelog: the function itself.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["hello", "hell…", "hello"]);
  },
};
