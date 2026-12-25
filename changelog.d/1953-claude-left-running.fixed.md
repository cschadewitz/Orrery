- **agents:** On Linux, a Claude Code that a crashed Orrery left running on the Claude Agent SDK route is
  stopped when `orrery serve` next starts (#1953), and a session that has to be stopped by force now takes
  the commands Claude started with it (#1954). Before, those commands kept running.
