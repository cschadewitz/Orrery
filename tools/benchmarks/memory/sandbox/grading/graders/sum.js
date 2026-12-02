// The verdict of the grading acceptance check (../../grading-check.js), made in the harness
// from what the probe gave back. It never loads the work.
export default {
  async adds(assert, { probe }) {
    assert.deepEqual(await probe(), [3, 30]);
  },
};
