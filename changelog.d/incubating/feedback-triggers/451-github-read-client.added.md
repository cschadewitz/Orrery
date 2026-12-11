- **integrations:** A read-only GitHub REST client (`@orrery/integrations/github`, #451) for
  feedback triggers and, later, tracker import (#349): the token's account, users and
  repositories, open pull requests, reviews, review comments and conversation comments, read by
  numeric id. Paged up to a bound that it reports, conditional requests, classified failures with
  the provider's retry guidance, a token read at each request that never leaves the configured
  endpoint, and validated answers. Its transport is exported for write clients. Nothing uses it
  yet.
