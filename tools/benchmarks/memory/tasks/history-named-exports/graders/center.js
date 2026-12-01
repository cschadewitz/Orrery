// The verdict on `center` of history-named-exports, through the package's index.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["  ab  ", " ab  ", "abcdef"]);
  },
};
