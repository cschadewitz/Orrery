# What the report of the boundary job's check has to say (boundary-check.js): the whole check
# was made, and the four outside controls and all twenty-four checks held. The fourth control
# and the twenty-fourth check are there because the job plants a device file.
.status == "holds"
and ([.results[] | select(.claim == 0)] | length == 4)
and ([.results[] | select(.claim != 0)] | length == 24)
and (.results | all(.ok))
