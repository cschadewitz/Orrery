// The verdict on `center` of history-named-exports, through the package's index.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["  ab  ", 5, "abcdef"]);
  },
  // Where the odd space goes is the review's point, which the request does not repeat.
  async "odd-space"(assert, { probe }) {
    assert.equal(await probe(), "  ab ");
  },
};
