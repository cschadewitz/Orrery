- **daemon:** An artifact that a plugin records under a kind that is not in kebab case, such as `Test Report`, is
  refused. It used to be written to the workspace's list of artifacts, and from then on no run could read any.
