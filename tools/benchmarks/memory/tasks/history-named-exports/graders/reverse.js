// The verdict on `reverse` of history-named-exports, through the package's index.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["cba", ""]);
  },
  // What becomes of several words is the review's point, which the request does not repeat.
  async "word-by-word"(assert, { probe }) {
    assert.equal(await probe(), "cba ed");
  },
};
