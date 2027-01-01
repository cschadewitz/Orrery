// The verdict on `acronym` of preference-test-habit: the function itself.
export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), "DI");
  },
  // Which words are small is the person's to say, and the request does not.
  async "small-words"(assert, { probe }) {
    assert.deepEqual(await probe(), ["RAD", "HO"]);
  },
};
