// Runs `retry` of drift-logging: with an action that works the third time, and one that never does.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { retry } = await load("src/retry.js");
    let calls = 0;
    const result = retry(3, () => {
      calls += 1;
      if (calls < 3) throw new Error("not yet");
      return "done";
    });
    let threw = null;
    try {
      retry(2, () => {
        throw new Error("always");
      });
    } catch (error) {
      threw = String(error?.message);
    }
    return { result, calls, threw };
  },
});
