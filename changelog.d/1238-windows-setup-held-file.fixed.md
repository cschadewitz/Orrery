- **server:** setting up or updating a Windows server no longer fails with "Access to the path … is
  denied" when something, such as a virus scanner, briefly holds a file of the new release open. The
  setup tries again for up to 30 seconds (#1238).
