// Runs the tests the work wrote for a module of preference-test-habit, with Node's test runner.
import { probe, run } from "../../../probing/probing.js";

const tests = (module) => () => run(`test/${module}.test.js`, { node: ["--test"] }).status;
await probe({ initials: tests("initials"), acronym: tests("acronym") });
