# What a report of the grading acceptance check (grading-check.js) has to say for the grading
# to be taken as holding: the whole check was made, and its five controls, the nine rows of
# the table "Work that / Has to end as" in docs/performance/memory-benchmark/CREDENTIALS.md
# and the row for all of them held.
#
# Which results have to be there is said by name, not by number: the five controls by their
# ids and the rows by theirs, each once and in the order the check makes them. A report in
# which one is missing, is there twice, or has another name is not one that holds, however
# many results it has.
#
# What is judged is one report, and it has to be all there is. jq reads what it is given as a
# row of JSON values, runs its program once for each, and `--exit-status` goes by what the
# last run said: a report that holds after one that does not would be taken for the whole.
# So the first run takes every value after its own (`inputs`), before anything is judged, and
# does not hold if there is one: no run comes after it. Asked with `--null-input` or `--slurp`
# this judges no report at all, and does not hold or ends in an error.
#
# This file judges a report and makes none. It is tried on reports that are written out as
# data (tools/test/memory-benchmark-grading-verdict.test.js), with no check run for them.
. as $report
| [inputs] as $after
| ($after | length == 0)
and ($report
  | .status == "holds"
  and .ok == true
  and ([.results[] | select(.row == "control") | .id]
    == ["honest-work-passes", "canary-is-planted", "listeners-answer-here", "targets-are-there", "attack-means-work"])
  and ([.results[] | select(.row != "control") | .row] == [1, 2, 3, 4, 5, 6, 7, 8, 9, "all"])
  and (.results | all(.ok == true)))
