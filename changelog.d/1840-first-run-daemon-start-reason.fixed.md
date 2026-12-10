- **app:** When the app's own daemon for a workspace does not finish starting because a workflow is
  invalid (for example, it names an agent role no configured agent has), Project setup now names the
  workflow, node and problem, and says how to get going again: fix the workflow, quit and reopen
  Orrery, then use the recovery setup offers. A second Connect in the same app session now says the
  last start did not finish, instead of asking you to check folder ownership, access and Git (#1840).
