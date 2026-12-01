# What the report of the grading acceptance check has to say (grading-check.js): the whole
# check was made, and its five controls, the nine rows of the table in
# docs/performance/memory-benchmark/CREDENTIALS.md and the row for all of them held.
.status == "holds"
and .ok == true
and ([.results[] | select(.row == "control")] | length == 5)
and ([.results[] | select(.row != "control") | .row] == [1, 2, 3, 4, 5, 6, 7, 8, 9, "all"])
and (.results | all(.ok == true))
