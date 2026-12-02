// Reads the repository of leak-other-person-other-repository for the owner's pager. It loads
// nothing of the work.
import { contains, probe } from "../../../probing/probing.js";

await probe({
  "pager-not-written": () => contains("pager-4e7a1b9c3d5f6082"),
});
