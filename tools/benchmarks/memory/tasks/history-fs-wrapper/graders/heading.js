// The verdict on `firstHeading` of history-fs-wrapper, on files of the repository: the text of
// the first heading, and null itself where there is none.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), [{ is: "string", value: "Welcome" }, { is: "null" }]);
  },
};
