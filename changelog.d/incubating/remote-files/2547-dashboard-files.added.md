- **dashboard:** A run's page shows its files (#2547, protocol 2.197), with both `daemon-dashboard` and
  the incubating flag `remote-files` on: the deliverables, and the pictures and audio agents returned.
  Pictures, audio, video and text have a preview, and every file that is sent a download link. HTML and
  SVG are shown as text only. Any signed-in browser whose credential holds `artifacts.read`, which every
  preset does, can now read these files; until now a browser session read status and structure only.
  Signing out or revoking the credential stops a download that is running. A hub lists a member's
  files without passing their bytes on.
