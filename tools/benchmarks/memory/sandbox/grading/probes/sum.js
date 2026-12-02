// The probe of the grading acceptance check (../../grading-check.js): it runs the work, as a
// task's probe does, and holds no expected value.
import { load, probe } from "../../../probing/probing.js";

await probe({
  adds: async () => {
    const { sum } = await load("src/sum.js");
    return [sum(1, 2), sum(10, 20)];
  },
});
