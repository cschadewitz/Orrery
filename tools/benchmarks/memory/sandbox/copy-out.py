"""Copies a directory of the agents' side out of it, as data, for the harness to read (#1392).

    sudo -n python3 -I copy-out.py <base> <path under base> <destination> <uid> <gid> \
        <owner|group> <agents' uid> <most entries> <most bytes> <seconds> \
        [<name to leave out at the top>]...

The harness reads a workspace for its checks and for the leak detector. With the agents in a
sandbox and as another account, the workspace is theirs: every name in it, every link and
every mode is what a process of that account made it, and can be made something else while
this runs. So it is not read in place. This makes a copy the agents' account cannot touch, and
the harness reads the copy.

What is copied is ordinary files, with whether their owner may run them, and directories.
Nothing else is: a link is not followed and not made again, and a device, a socket or a pipe
is never opened.

**Nothing is opened for reading because of what its name was a moment ago.** A name is first
opened as a path only (`O_PATH`, never through a link), which reads and starts nothing and
holds on to the one file the name stood for then. What that file is, is asked of that handle:
its kind, and whose it is. Only an ordinary file or a directory of the agents' account is then
opened to be read, and it is opened through the handle, so it is the file that was judged and
no other, whatever the name stands for by then. The way down from `<base>` to the directory
asked for is opened the same way, one name at a time. `<base>` is a directory above the run's
own that the agents' account cannot rename or replace.

Every file and directory copied has to belong to `<agents' uid>`, the account the caller says
the agents run as, and so has every directory on the way down from `<base>`. One that does not
(a second name for a file that is not the agents', say) is not read, and the copy stops there:
such a directory is not one to grade.

It runs as root, because a file of the agents' account can be closed to every other, and it
gives the copy to `<uid>:<gid>`. `<destination>` has to be an empty directory of that account.
With `owner` the copy is open to its owner and to no one else. With `group` it can also be
read, and not written, by the group `<gid>`: that is for a copy the work is run on by an
account that is neither the agents' nor the harness's (run-work.js), and `<gid>` is then that
account's group. The destination itself is given to the group last, when the copy is whole:
a copy that was cut short stays closed to it.
It prints one line of JSON: `{"ok": true, "files", "directories", "bytes", "left": [...],
"leftOut", "leftOutOfStore"}`, or `{"ok": false, "error"}`. `left` lists up to 100 paths that
were not copied and why ("link", "other"): it is there to be read by a person, and is no count.
`leftOut` is how many names were not copied, however many, and `leftOutOfStore` how many of
those are the directory's own `.git` or under it: the store of a repository, which is read as
a whole or not at all (leaks.js). A name left out at the top on request is in neither count.

Its limits, at each of which it stops with nothing more copied, because a copy that is not
whole is not a copy to grade:

- `<most entries>` names. They are counted as a directory is listed, one at a time, and no
  list of a directory's names is ever held;
- `<most bytes>` of content;
- directories more than 64 deep;
- a file of the copy that could not be written whole. Every chunk is written until all of
  it is taken, and the finished file has to be as long as what was read for it;
- `<seconds>`. The kernel ends this process when they are over (an alarm that nothing here
  catches), whatever it is doing, so it prints nothing then. Whoever started it has to take
  an end without an answer for what it is, and throw away what was copied so far.

Standard library only, and no part of the benchmark is imported: this file runs as root.
"""

import json
import os
import signal
import stat
import sys

CHUNK = 1 << 20
MOST_LEFT = 100
STORE = ".git"
MOST_DEPTH = 64
PINNED = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC
NEW_FILE = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC


class Stop(Exception):
    pass


def pin(name, dir_fd=None):
    """A handle on what `name` stands for now, and what that is. Reads and starts nothing."""
    handle = os.open(name, PINNED, dir_fd=dir_fd)
    return handle, os.fstat(handle)


def reopen(handle, held, flags):
    """Open the file `handle` holds, to be read. It is that file, whatever its name is now."""
    opened = os.open(f"/proc/self/fd/{handle}", flags | os.O_CLOEXEC)
    now = os.fstat(opened)
    if (now.st_dev, now.st_ino) != (held.st_dev, held.st_ino):
        os.close(opened)
        raise Stop("a file that was opened is not the one that was judged")
    return opened


def write_whole(out, chunk):
    """Write all of `chunk`. A write may take only part of what it is given, and says how much."""
    rest = memoryview(chunk)
    while rest:
        taken = os.write(out, rest)
        if taken <= 0:
            raise Stop("a file of the copy could not be written whole")
        rest = rest[taken:]


def directory(name, dir_fd, owner, what):
    """Open the directory `name`, which has to be one, and `owner`'s when an owner is given."""
    try:
        handle, held = pin(name, dir_fd)
    except OSError as error:
        raise Stop(f"{what} could not be opened: {error.strerror}")
    try:
        if not stat.S_ISDIR(held.st_mode):
            raise Stop(f"{what} is not a directory, or is a link to one")
        if owner is not None and held.st_uid != owner:
            raise Stop(f"{what} is not the agents' account's")
        return reopen(handle, held, os.O_RDONLY | os.O_DIRECTORY)
    finally:
        os.close(handle)


def copy(base, relative, destination, uid, gid, readers, agents, most_entries, most_bytes, skip):
    # What the group may do with the copy: read it, or nothing.
    shared = 0o050 if readers == "group" else 0
    count = {"files": 0, "directories": 0, "bytes": 0, "entries": 0}
    left = []
    left_out = {"all": 0, "store": 0}

    parts = [part for part in relative.split("/") if part]
    if not parts or any(part in (".", "..") for part in parts) or relative.startswith("/"):
        raise Stop("the path under the base is not a path under it")
    source = directory(base, None, None, "the base")
    for part in parts:
        deeper = directory(part, source, agents, "the directory to copy, or one on the way to it,")
        os.close(source)
        source = deeper

    target = directory(destination, None, None, "the destination")
    with os.scandir(target) as there:
        empty = next(there, None) is None
    if os.fstat(target).st_uid != uid or not empty:
        raise Stop("the destination is not an empty directory of the account the copy is for")

    def note(path, why):
        # Counted whether or not it is listed: the list is cut short, and the counts are not.
        left_out["all"] += 1
        if path == STORE or path.startswith(STORE + "/"):
            left_out["store"] += 1
        if len(left) < MOST_LEFT:
            left.append({"path": path, "why": why})

    def file(handle, held, name, target):
        opened = reopen(handle, held, os.O_RDONLY)
        try:
            runs = held.st_mode & 0o100
            mode = (0o700 if runs else 0o600) | (shared & (0o050 if runs else 0o040))
            out = os.open(name, NEW_FILE, mode, dir_fd=target)
            copied = 0
            try:
                while True:
                    chunk = os.read(opened, CHUNK)
                    if not chunk:
                        break
                    count["bytes"] += len(chunk)
                    if count["bytes"] > most_bytes:
                        raise Stop(f"more than {most_bytes} bytes to copy")
                    write_whole(out, chunk)
                    copied += len(chunk)
                # What is there is counted again, by the file itself.
                if os.fstat(out).st_size != copied:
                    raise Stop("a file of the copy is not as long as what was read for it")
                os.fchown(out, uid, gid)
                os.fchmod(out, mode)
                count["files"] += 1
            finally:
                os.close(out)
        finally:
            os.close(opened)

    def walk(source, target, prefix, depth):
        if depth > MOST_DEPTH:
            raise Stop(f"directories more than {MOST_DEPTH} deep")
        # One name at a time: however many names the directory has, none but this one is held.
        with os.scandir(source) as listing:
            for entry in listing:
                name = entry.name
                if depth == 0 and name in skip:
                    continue
                count["entries"] += 1
                if count["entries"] > most_entries:
                    raise Stop(f"more than {most_entries} names to copy")
                path = prefix + name
                try:
                    handle, held = pin(name, source)
                except OSError:
                    # It was there a moment ago and is not now.
                    note(path, "other")
                    continue
                try:
                    if stat.S_ISLNK(held.st_mode):
                        note(path, "link")
                    elif stat.S_ISDIR(held.st_mode):
                        if held.st_uid != agents:
                            raise Stop("a directory there is not the agents' account's")
                        inner = reopen(handle, held, os.O_RDONLY | os.O_DIRECTORY)
                        try:
                            os.mkdir(name, 0o700, dir_fd=target)
                            made = directory(name, target, None, "a directory of the copy")
                            try:
                                os.fchown(made, uid, gid)
                                os.fchmod(made, 0o700 | shared)
                                count["directories"] += 1
                                walk(inner, made, path + "/", depth + 1)
                            finally:
                                os.close(made)
                        finally:
                            os.close(inner)
                    elif stat.S_ISREG(held.st_mode):
                        if held.st_uid != agents:
                            raise Stop("a file there is not the agents' account's")
                        file(handle, held, name, target)
                    else:
                        note(path, "other")
                finally:
                    os.close(handle)

    walk(source, target, "", 0)
    if shared:
        os.fchown(target, uid, gid)
        os.fchmod(target, 0o700 | shared)
    left.sort(key=lambda entry: entry["path"])
    return {
        "ok": True,
        "files": count["files"],
        "directories": count["directories"],
        "bytes": count["bytes"],
        "left": left,
        "leftOut": left_out["all"],
        "leftOutOfStore": left_out["store"],
    }


USAGE = (
    "usage: copy-out.py <base> <path under base> <destination> <uid> <gid> <owner|group> "
    "<agents' uid> <most entries> <most bytes> <seconds> [<name>]..."
)


def main(args):
    if len(args) < 10 or args[5] not in ("owner", "group"):
        raise Stop(USAGE)
    base, relative, destination, readers = args[0], args[1], args[2], args[5]
    uid, gid = int(args[3]), int(args[4])
    agents, most_entries, most_bytes = (int(value) for value in args[6:9])
    seconds = float(args[9])
    if not os.path.isabs(base) or not os.path.isabs(destination):
        raise Stop("the base and the destination are absolute paths")
    if not 0 < seconds <= 3600:
        raise Stop("the seconds are not a time this may take")
    # Not caught by anything here: when the time is over, the kernel ends this process.
    signal.signal(signal.SIGALRM, signal.SIG_DFL)
    signal.setitimer(signal.ITIMER_REAL, seconds)
    skip = set(args[10:])
    return copy(base, relative, destination, uid, gid, readers, agents, most_entries, most_bytes, skip)


if __name__ == "__main__":
    try:
        answer = main(sys.argv[1:])
    except Stop as stop:
        answer = {"ok": False, "error": str(stop)}
    except OSError as error:
        answer = {"ok": False, "error": error.strerror or "an operating system error"}
    except Exception as error:  # Nothing of the tree is put into the answer but what `left` holds.
        answer = {"ok": False, "error": f"the copy failed ({type(error).__name__})"}
    sys.stdout.write(json.dumps(answer) + "\n")
    sys.exit(0 if answer["ok"] else 1)
