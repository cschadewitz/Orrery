- **app:** "Connect an agent" signs GitHub Copilot CLI in from the app. In the Install and sign
  in step, **Sign in to GitHub Copilot CLI** runs Copilot's own device-code sign-in on this
  computer, shows the code to enter and an **Open sign-in page** button, and says when Copilot is
  signed in. Only the pinned build Orrery verified runs: the app asks first, in its own dialog
  naming the exact executable, then runs a private copy that still hashes to that build, signing in only to an existing
  Copilot profile that is private to the person and named in that dialog. Not
  offered on Windows. **Cancel sign-in**, leaving the step, closing the panel or the timeout stops
  the sign-in's whole process group. Copilot keeps its credential; the app stores and sends none.
  Codex and the other agents keep the sign-in command to copy.
