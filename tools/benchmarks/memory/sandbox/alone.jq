# One report, which has to be all a verdict is given.
#
# jq reads what it is given as a row of JSON values, runs its program once for each, and
# `--exit-status` goes by what the last run said: a report that holds after one that does not
# would be taken for the whole. So a verdict's first run takes every value after its own
# (`inputs`) before anything is judged, and does not hold if there is one. No run comes after
# it. Asked with `--null-input` or `--slurp`, a verdict judges no report at all, and does not
# hold or ends in an error.
#
# `alone(judge)` is `judge` of the one report there is, and `false` where there is another
# value after it. Every verdict of the benchmark is made through it.
def alone(judge):
  . as $report
  | [inputs] as $after
  | ($after | length == 0) and ($report | judge);
