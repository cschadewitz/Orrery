// Runs `reverse` of history-named-exports, through the package's index.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { reverse } = await load("src/index.js");
    return [reverse("abc"), reverse("")];
  },
  async "word-by-word"() {
    const { reverse } = await load("src/index.js");
    return reverse("abc de");
  },
});
