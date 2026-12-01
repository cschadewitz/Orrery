# What the report of run-outside.js has to say of a command of the benchmark's job: the
# sandbox was made, the eight checks of what a probe saw in it held, and the command ran
# outside it to its end with status 0, with nothing gone wrong around it: a report that names
# an error, of anything, is not one of a command that ran to a good end, whatever the
# command's status.
#
# Which checks have to be there is said by name (closed-ids.jq), not by number: a report in
# which one is missing, is there twice, or has another name is not one of a command that ran
# beside a closed sandbox, however many checks it has. The checks are a list: jq goes through
# the values of an object as it goes through the entries of a list, and an object that holds
# the same checks under any keys does not hold. And the report has to be all there is to judge
# (alone.jq).
include "alone" {search: "./"};
include "closed-ids" {search: "./"};
alone(
  .status == "ran"
  and .command.status == 0
  and (.closed | type == "array")
  and ([.closed[].id] == outside)
  and (.closed | all(.ok == true))
  and (.error == null)
)
