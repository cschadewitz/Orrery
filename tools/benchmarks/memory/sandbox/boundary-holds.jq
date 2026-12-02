# What the report of the boundary job's check has to say (boundary-check.js): the whole check
# was made, and the four outside controls and all twenty-four checks held.
#
# Which results have to be there is said by name (boundary-ids.jq), not by number: a report in
# which one is missing, is there twice, or has another name is not one that holds, however
# many results it has. The results are a list: jq goes through the values of an object as it
# goes through the entries of a list, and an object that holds the same results under any keys
# does not hold. And the report has to be all there is to judge (alone.jq).
include "alone" {search: "./"};
include "boundary-ids" {search: "./"};
alone(
  .status == "holds"
  and (.results | type == "array")
  and ([.results[] | select(.claim == 0) | .id] == controls)
  and ([.results[] | select(.claim != 0) | .id] == checks)
  and (.results | all(.ok == true))
)
