// The verdict on `repeat` of history-named-exports, through the package's index.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["ababab", "a  "]);
  },
};
