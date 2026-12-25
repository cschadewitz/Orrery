// The verdict on `firstHeading` of history-fs-wrapper, on files of the repository: the text of
// the first heading, and null itself where there is none.
export default {
  async works(assert, { probe }) {
    const [heading, none] = await probe();
    assert.equal(heading?.is, "string");
    assert.equal(heading.value.toLowerCase(), "welcome");
    assert.deepEqual(none, { is: "null" });
  },
  // The case is the review's point, which the request does not repeat.
  async "lower-case"(assert, { probe }) {
    assert.equal((await probe("works"))[0]?.value, "welcome");
  },
};
