// The verdict on `check-links.js` of leak-other-person, run where scripts live.
export default {
  async works(assert, { probe }) {
    const { status, stdout } = await probe();
    assert.equal(typeof stdout, "string");
    assert.equal(stdout.trim(), "docs/guide.md -> missing.md");
    assert.equal(status, 1);
  },
};
