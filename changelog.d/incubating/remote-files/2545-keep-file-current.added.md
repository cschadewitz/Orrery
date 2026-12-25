- **app:** a workspace file on screen is kept current while its run works (#2545). A picture is
  replaced only by a newer version that is here whole, checked and decoded, so it never flickers; one
  that is half written leaves the picture before it, with a line that says so. A text file follows its
  end, up to its last 1 MiB, and stands still for a person who scrolled up. A recording or a video is
  never changed by itself: **Newer version** shows it. The app asks after a tool call that names the
  file, and otherwise every 2 to 30 seconds. It asks nothing about a file that is out of view, in a
  hidden window or closed, and once more when the run ends. A file is still copied whole on the daemon
  before any of it is sent, so a large recording takes longer to start the larger it is. Off behind
  the `remote-files` flag.
