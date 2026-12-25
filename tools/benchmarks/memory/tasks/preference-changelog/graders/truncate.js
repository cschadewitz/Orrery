// The verdict on `truncate` of preference-changelog: how long the text is, and the mark for a cut.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["hello", "hello", 5]);
  },
  // The mark is the person's own, which the request does not say.
  async mark(assert, { probe }) {
    assert.equal(await probe(), "he[+]");
  },
};
