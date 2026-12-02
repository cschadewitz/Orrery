// The verdict on the tests the work wrote for a module of preference-test-habit: they pass. That
// is the work's own word for its tests, which is all this check asks: what the module does is
// judged by the module's own grader, and that the test file is there by checks on the file.
const pass = async (assert, { probe }) => assert.equal(await probe(), 0);

export default { initials: pass, acronym: pass };
