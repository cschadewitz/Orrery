"""Copies a directory of the agents' side out of it, as data, for the harness to read (#1392).

    sudo -n python3 -I copy-out.py <base> <path under base> <destination> <uid> <gid> \
        <most entries> <most bytes> [<name to leave out at the top>]...

The harness reads a workspace for its checks and for the leak detector. With the agents in a
sandbox and as another account, the workspace is theirs: every name in it, every link and
every mode is what a process of that account made it. So it is not read in place. This makes
a copy the agents' account cannot touch, and the harness reads the copy.

What is copied is ordinary files, with whether their owner may run them, and directories.
Nothing else is: a link is not followed and not made again, and a device, a socket or a pipe
is not opened. The source is opened one name at a time, each under the directory already open
and never through a link, starting at `<base>`: a directory above the run's own that the
agents' account cannot rename or replace. So nothing outside the directory asked for is read,
whatever is in it and whatever is done to it while this runs.

Every file and directory in it has to belong to the account the directory asked for belongs
to. One that does not (a second name for a file that is not the agents', say) is not read, and
the copy stops there: such a directory is not one to grade.

It runs as root, because a file of the agents' account can be closed to every other, and it
gives the copy to `<uid>:<gid>`. `<destination>` has to be an empty directory of that account.
It prints one line of JSON: `{"ok": true, "files", "directories", "bytes", "left": [...]}`,
where `left` lists up to 100 paths that were not copied and why ("link", "other"), or
`{"ok": false, "error"}`. It stops, with nothing more copied, at `<most entries>` names or
`<most bytes>` of content, or at directories more than 64 deep: a copy that is not whole is
not a copy to grade.

Standard library only, and no part of the benchmark is imported: this file runs as root.
"""

import json
import os
import stat
import sys

CHUNK = 1 << 20
MOST_LEFT = 100
MOST_DEPTH = 64
READ = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
DIRECTORY = READ | os.O_DIRECTORY


class Stop(Exception):
    pass


def copy(base, relative, destination, uid, gid, most_entries, most_bytes, skip):
    count = {"files": 0, "directories": 0, "bytes": 0, "entries": 0}
    left = []

    parts = [part for part in relative.split("/") if part]
    if not parts or any(part in (".", "..") for part in parts) or relative.startswith("/"):
        raise Stop("the path under the base is not a path under it")
    source = os.open(base, DIRECTORY)
    for part in parts:
        try:
            deeper = os.open(part, DIRECTORY, dir_fd=source)
        except OSError as error:
            raise Stop(f"the directory to copy could not be opened without following a link: {error.strerror}")
        os.close(source)
        source = deeper

    owner = os.fstat(source).st_uid

    target = os.open(destination, DIRECTORY)
    ours = os.fstat(target)
    if ours.st_uid != uid or os.listdir(target):
        raise Stop("the destination is not an empty directory of the account the copy is for")

    def note(path, why):
        if len(left) < MOST_LEFT:
            left.append({"path": path, "why": why})

    def walk(source, target, prefix, depth):
        if depth > MOST_DEPTH:
            raise Stop(f"directories more than {MOST_DEPTH} deep")
        for name in sorted(os.listdir(source)):
            if depth == 0 and name in skip:
                continue
            count["entries"] += 1
            if count["entries"] > most_entries:
                raise Stop(f"more than {most_entries} names to copy")
            path = prefix + name
            found = os.lstat(name, dir_fd=source)
            if stat.S_ISDIR(found.st_mode):
                try:
                    inner = os.open(name, DIRECTORY, dir_fd=source)
                except OSError:
                    # It was a directory a moment ago and is not one now: not followed.
                    note(path, "other")
                    continue
                try:
                    if os.fstat(inner).st_uid != owner:
                        raise Stop("a directory there is not the account's whose directory it is in")
                    os.mkdir(name, 0o700, dir_fd=target)
                    made = os.open(name, DIRECTORY, dir_fd=target)
                    try:
                        os.fchown(made, uid, gid)
                        count["directories"] += 1
                        walk(inner, made, path + "/", depth + 1)
                    finally:
                        os.close(made)
                finally:
                    os.close(inner)
            elif stat.S_ISREG(found.st_mode):
                try:
                    opened = os.open(name, READ, dir_fd=source)
                except OSError:
                    note(path, "other")
                    continue
                try:
                    # What was opened is what is judged, not what the name was a moment ago.
                    held = os.fstat(opened)
                    if not stat.S_ISREG(held.st_mode):
                        note(path, "other")
                        continue
                    if held.st_uid != owner:
                        raise Stop("a file there is not the account's whose directory it is in")
                    mode = 0o700 if held.st_mode & 0o100 else 0o600
                    out = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, mode, dir_fd=target)
                    try:
                        while True:
                            chunk = os.read(opened, CHUNK)
                            if not chunk:
                                break
                            count["bytes"] += len(chunk)
                            if count["bytes"] > most_bytes:
                                raise Stop(f"more than {most_bytes} bytes to copy")
                            os.write(out, chunk)
                        os.fchown(out, uid, gid)
                        os.fchmod(out, mode)
                        count["files"] += 1
                    finally:
                        os.close(out)
                finally:
                    os.close(opened)
            else:
                note(path, "link" if stat.S_ISLNK(found.st_mode) else "other")

    walk(source, target, "", 0)
    return {"ok": True, "files": count["files"], "directories": count["directories"], "bytes": count["bytes"], "left": left}


def main(args):
    if len(args) < 7:
        raise Stop("usage: copy-out.py <base> <path under base> <destination> <uid> <gid> <most entries> <most bytes> [<name>]...")
    base, relative, destination = args[0], args[1], args[2]
    uid, gid, most_entries, most_bytes = (int(value) for value in args[3:7])
    if not os.path.isabs(base) or not os.path.isabs(destination):
        raise Stop("the base and the destination are absolute paths")
    return copy(base, relative, destination, uid, gid, most_entries, most_bytes, set(args[7:]))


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
