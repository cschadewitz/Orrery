- **cli:** `orca-cli remote copy-workflows <host> --tailnet --workflow <id>` copies workflows from
  this workspace to a managed server, with the prompt templates they use that the server lacks and
  any workflow they run that it does not have yet, lists them in the server's own configuration
  and applies it there. `orca-cli remote add --tailnet --workflow <id>` does the same as part of
  the setup. It follows the same rules as the app's **Copy to configuration**, and lists nothing
  unless every file arrived intact (#1235).
