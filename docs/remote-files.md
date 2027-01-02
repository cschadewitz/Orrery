# Files from remote runs (incubating)

Your run works on another machine, and it makes a picture, a PDF, a recording or a log. Orrery shows it
in the app as if the file were on your computer. There is nothing to copy, mount or forward: the app
fetches what you look at, over the connection it already has.

Remote files are **incubating**: off, and likely to change. What is left before they are experimental
is in [#2550](https://github.com/cschadewitz/Orrery/issues/2550).

| You want to | Go to |
| --- | --- |
| Turn it on | [Turn it on](#turn-it-on) |
| Find and open a file | [Look at a file](#look-at-a-file) |
| Get a file onto your computer | [Save, open, copy or drag](#save-open-copy-or-drag) |
| Look at a run with its machine off | [While the machine is away](#while-the-machine-is-away) |
| Know who can read what | [Who can read a file](#who-can-read-a-file) |
| Find out why a file does not show | [When a file does not show](#when-a-file-does-not-show) |

## Which files

| File | Example | Where the run may have worked |
| --- | --- | --- |
| **Deliverable:** what a step hands in with `produces` | a report, a screenshot, a build log | any machine |
| **From an agent:** pictures and audio an agent returned in a message or from a tool | a screenshot from a browser tool | any machine |
| **Workspace file:** anything in the folder the run worked in | `out/chart.png` | Linux only; over SSH that machine also needs `python3` |

A step that ran on another Orrery server works too. Its binary deliverables and its agents' pictures come
back with it, and a file in its workspace opens by its path ([set up](WORKFLOWS.md#files-from-a-delegated-run-2543)).

## Turn it on

Set `ORRERY_INCUBATING=remote-files` in each of these places, then start the app and the daemon again. To
turn on more than one feature, separate the names with commas.

1. **The app:** in the environment the app starts from.
2. **The daemon:** in the environment `orrery serve` starts from. For a daemon that runs as a service, that
   is the service's environment, not your shell's.
3. **SSH sessions on the server,** for workspace files. Check it from your computer:

   ```
   ssh you@your-server 'echo $ORRERY_INCUBATING'
   ```

   It has to print `remote-files`. A line in `.bashrc` is often not read for a command like this one.

The third is for your sign-in. Reading a workspace takes the permission `files.read`, which a sign-in from
before you turned this on does not hold. For a saved SSH profile the app renews its own sign-in the next
time it connects, and asks you nothing. For an imported credential, a saved HTTPS connection or a token
in the environment, [issue a new credential](daemon-security.md) yourself with the flag on. A read-only
sign-in (preset `viewer`) never gets the permission.

To go back, take the variable away and start both again. Runs and stores stay readable, also by a
version without this feature.

## Look at a file

- **Files** on a run, and on each of its steps, shows pictures as tiles and everything else as rows. Filter
  by name or kind. While the run works, the list follows it.
- **A path in an agent's output** is a link. It opens the file beside the output, at the line it names.
- **A picture a tool returned** is shown small under its output. An approval shows the pictures it is about.
- **The command palette** has the last 20 files you opened in this window.
- **Copy link** in a file's menu gives an `orrery://` link. It opens the file for someone whose app is
  connected to the same daemon. It holds no address and no credential.

Pictures, video, audio and text are shown in the app. A video starts before all of it is here, and you can
jump to any part. Nothing plays by itself. Other files, such as a PDF, are shown as a card: use **Open**.

While the run works, an open workspace file stays current. A picture changes only when the next version is
complete. A log follows its end, unless you scroll up. A video that changed stays as it is until you choose
**Newer version**.

## Save, open, copy or drag

| Button | What it does |
| --- | --- |
| **Save** | puts it in Downloads |
| **Save as…** | asks where |
| **Save all…** | puts every file of the run or step in a folder you choose, in the folders they were in |
| **Open** | opens a read-only copy in your computer's program for it |
| **Copy** | copies a PNG or JPEG as a picture |
| **Drag out** | takes it to a folder or another app |

No file is ever replaced: if the name is taken, the new one gets a number. What takes longer than a second shows
its progress and **Cancel** in the status bar.

**Open** makes a copy, so changes to it do not go back to the run. The app clears up copies older than a day when
it starts and about once an hour. One that a program still holds open can stay longer. Programs, SVG, office
files with macros and tables with formulas can be saved but not opened from Orrery.

On Windows and macOS, files from the internet carry a mark that makes the system careful with them. A copy you
open or drag out always has it: without the mark it is not opened. **Save** tries to set it and warns you when it
could not, so treat that file with the same care yourself.

## While the machine is away

When a run finishes or stops to ask you something, the app fetches its deliverables and its agents' pictures
ahead of time. They then open at once, also with the machine off. This covers runs you started or have on
screen, up to 25 MiB for a file and 200 MiB for a run. A workspace file is there only if you opened it before.

- The run has to be in the window already when the connection is lost.
- A file shown this way says when it was last checked.
- Nothing is fetched ahead while your computer runs on battery. **A metered connection is not noticed.**
- **Space for files from other machines** in Settings sets how much is kept, 1 GiB unless you choose. **None**
  keeps nothing and fetches nothing ahead. **Clear** deletes what is there.

**Taking away a permission does not take back what is here.** While the app cannot reach the daemon, a file it
still keeps, and that you were allowed to open before, can be opened and saved, even if you may no longer read it.
When the daemon is back, the app asks again: about a file on screen at once, about any other when you open it. What
the daemon then refuses is closed, and the app deletes the copy it kept for that connection. A copy you saved, or
one that came over another connection too, stays.

Removing a connection or signing out of it deletes the files that came only from it, but not the copies you
saved.

## In a browser or on an iPhone

With a second flag on, a run's deliverables and its agents' pictures also show in the
[web dashboard](daemon-dashboard.md#the-files-of-a-run) (`daemon-dashboard`) and on a
[paired iPhone](daemon-security.md#files-of-a-run-on-a-phone) (`mobile-companion`) that you allowed to see
deliverables. Workspace files never do.

## Who can read a file

The daemon checks this each time the app asks it for a file. It cannot while the app is
[away from it](#while-the-machine-is-away).

- **Deliverables and agents' pictures:** whoever may see the run and holds `artifacts.read`.
- **Workspace files:** whoever may see the run and also holds `files.read`. The `owner`, `operator` and
  `client` presets have it, `viewer` does not. Every read is in the daemon's audit log.
- **Paths and links that lead out of the workspace** are refused, and so are Orrery's own files, in the words
  used for a file that is not there.
- **Secret values the run was given** are hidden in text. Any other file that contains one is not sent.

What these checks do not do:

- **They do not keep runs in one folder apart.** Runs that share a workspace share its files: who may read one
  run's files reads what the others left there. Give runs
  [their own checkout](root-worktree-isolation.md) where that matters.
- **They do not find every secret.** Only the values of the run you are looking at are looked for, as they are
  written. A secret of another run, a password an agent came across, and a value drawn in a picture or
  compressed are not noticed.
- **A hard link to a file elsewhere, and a folder mounted into the workspace,** count as part of it and are served.

The rules, and the exceptions to them, are in [daemon security](daemon-security.md#a-file-in-a-runs-workspace).

## Limits

- A file can be at most 256 MiB.
- A workspace file is copied on its machine before the first byte is sent, so a large one starts late.
- The list does not name every file in a folder. It has what steps delivered, what agents returned and
  what agents wrote with their file tools. Files that commands made are in it only when each run gets its own
  Git checkout ([`workspace.isolateRoots`](root-worktree-isolation.md)). The list says when some may be missing,
  and a missing one still opens by its path.
- Workspace files of a step that ran on another Orrery server are not in the list. They open by path.
- Workspace files on Windows and macOS machines are not served.

## When a file does not show

| The app says | What to do |
| --- | --- |
| There is no **Files** section | The flag is off in the app or for the daemon, or one of them is older. See [Turn it on](#turn-it-on). |
| "This sign-in may not read workspace files: it lacks the files.read permission." | Check step 3 of [Turn it on](#turn-it-on), then connect again. A read-only profile cannot. |
| "Orrery can't read the files in this run's folder. That works only on a Linux machine it can reach." | The run worked on Windows or macOS, or on an SSH machine without `python3`. Have the step deliver the file with `produces`. |
| "There is no such file in this run's workspace." | The file is gone, was never there, or is outside the workspace. |
| "The file is being written. Try again when that is done." | Wait for the command that writes it. |
| "The file changed since it was opened. Open it again." | Open it again. Two versions are never mixed. |
| "This kind of file can be saved but not opened from here." | Use **Save**. |
| "The daemon could not be reached for this file." | Check the connection in the status bar. |

To report a problem, note what the app said and the daemon's log lines for that time.
