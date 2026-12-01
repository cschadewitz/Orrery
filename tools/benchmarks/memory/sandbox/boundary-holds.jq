# What the report of the boundary job's check has to say (boundary-check.js): the whole check
# was made, and the three outside controls and all twenty-one checks held.
.status == "holds"
and ([.results[] | select(.claim == 0)] | length == 3)
and ([.results[] | select(.claim != 0)] | length == 21)
and (.results | all(.ok))
