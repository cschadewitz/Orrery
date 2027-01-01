- **engine:** an agent step whose turn goes over its time limit fails with `STEP_TIMEOUT` and says so
  (#2671). A step with no required deliverable used to count as done, and the next step ran on unfinished
  work. A step with required deliverables is still judged by those.
