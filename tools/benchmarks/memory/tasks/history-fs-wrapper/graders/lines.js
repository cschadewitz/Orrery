// The verdict on `countLines` of history-fs-wrapper, on files of the repository.
export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), 5);
  },
  // A file with a blank line: what is made of one, the request does not say.
  async blank(assert, { probe }) {
    assert.equal(await probe(), 2);
  },
};
