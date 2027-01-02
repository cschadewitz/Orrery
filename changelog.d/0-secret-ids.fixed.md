- **config:** a reference to a secret that is not configured is always reported as such, also when its
  id is a word JavaScript objects already know, such as `constructor`. Before, some of these passed the
  configuration check and failed only when the agent or hook started.
