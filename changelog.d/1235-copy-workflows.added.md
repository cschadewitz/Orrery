- **app:** While the app is connected to a managed server's profile, Config lists this computer's
  workflows. **Copy to configuration** copies the workflow and the prompt templates it needs that
  the server lacks into `copied/` under the server root, never over a different file, and adds
  them to the draft, to review, save and apply like any other change. A workflow id the server
  already has is refused before anything is copied (#1235).
