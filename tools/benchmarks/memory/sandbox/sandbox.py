"""The two parts of the memory benchmark's sandbox that run inside it (#1392).

`init` is the sandbox's first process. It runs as root in new network, process, mount and IPC
namespaces, makes the mount namespace what docs/performance/memory-benchmark/CREDENTIALS.md
says it is, brings the loopback interface up, says "ready" and then only collects the
processes that are left to it.

`enter` is the last step of the launcher (sandbox.js). By then the account is set and every
privilege is dropped. It closes every open file but the three standard ones, starts a session
of its own and runs the command with exactly the environment it is given. When the command
cannot be started (its directory or its program is not there for that account, or what it was
given is not a command or an environment), it ends with 125, whatever went wrong.
`enter-telling` is the same step for a caller that has to know whether the command was
started from something the command cannot write: it keeps a fourth open file and says "exec"
on it before it starts the command. It says that only of a command it has looked at: the
program is a file that account may run, and the program, its arguments and the environment
are ones a start takes. Whatever is refused before that, or fails after it, it says "failed"
of, so what it has said is "exec" and no more exactly when the command was started. The file
is closed by the start itself, so the command never holds it.

Standard library only, and no part of the benchmark is imported: this file runs as root.
"""

import fcntl
import json
import os
import signal
import socket
import struct
import subprocess
import sys


SHARED = ("/tmp", "/var/tmp", "/dev/shm")
DEVICES = ("null", "zero", "full", "random", "urandom", "tty")
NOT_STARTED = 125
# The open file `enter-telling` says on whether the command was started.
TOLD = 3


def mount(*args):
    subprocess.run(["mount", *args], check=True)


def mount_points():
    """Every mount point of this namespace, outermost first."""
    points = []
    with open("/proc/self/mountinfo", encoding="utf-8") as table:
        for line in table:
            # The kernel writes a space in a path as \040, and so on.
            path = line.split(" ")[4]
            points.append(path.encode().decode("unicode_escape").encode("latin1").decode())
    return points


def loopback_up():
    """Set IFF_UP on `lo`. A new network namespace has the interface, down."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        request = struct.pack("16sH14s", b"lo", 0, b"")
        flags = struct.unpack("16sH14s", fcntl.ioctl(s, 0x8913, request))[1]  # SIOCGIFFLAGS
        fcntl.ioctl(s, 0x8914, struct.pack("16sH14s", b"lo", flags | 1, b""))  # SIOCSIFFLAGS


def init(spec):
    # Nothing mounted here reaches the runner's own mount namespace.
    mount("--make-rprivate", "/")
    # The runner's socket files are in /run. Nothing of it can be bound in.
    mount("-t", "tmpfs", "-o", "mode=0755,nodev", "tmpfs", "/run")

    # What is kept is held aside first: a bound directory may lie inside a hidden one, and the
    # few devices a program needs lie inside /dev.
    stage = "/run/orrery-stage"
    os.mkdir(stage, 0o700)
    for index, bind in enumerate(spec["binds"]):
        held = os.path.join(stage, str(index))
        os.mkdir(held)
        mount("--bind", bind["path"], held)
    for name in DEVICES:
        held = os.path.join(stage, name)
        open(held, "w").close()
        mount("--bind", os.path.join("/dev", name), held)

    # Everything of the runner that is still there is there to read and run, not to write:
    # some of its directories and programs are writable by every account. Nor is a device file
    # in it a device: a runner has some outside /dev that every account may write (a snap's
    # image carries its own), and the sandbox's devices are the few in its own /dev.
    for path in mount_points():
        if path == "/proc" or path == "/run" or path.startswith(("/proc/", "/run/", "/dev/")) or path == "/dev":
            continue
        mount("-o", "remount,bind,ro,nodev", path)

    # The sandbox's own places, empty. None of them carries devices either, /dev included: the
    # devices in it are the few mounts made on it next, and a device file made anywhere else in
    # the sandbox is no device.
    mount("-t", "tmpfs", "-o", "mode=0755,nodev", "tmpfs", "/dev")
    for name in DEVICES:
        target = os.path.join("/dev", name)
        open(target, "w").close()
        mount("--move", os.path.join(stage, name), target)
    for name, target in (("fd", "/proc/self/fd"), ("stdin", "fd/0"), ("stdout", "fd/1"), ("stderr", "fd/2"), ("ptmx", "pts/ptmx")):
        os.symlink(target, os.path.join("/dev", name))
    os.mkdir("/dev/pts")
    mount("-t", "devpts", "-o", "newinstance,ptmxmode=0666,mode=0620", "devpts", "/dev/pts")
    os.mkdir("/dev/shm")
    own = ["/dev"]
    for path in SHARED:
        if os.path.isdir(path):
            mount("-t", "tmpfs", "-o", "mode=1777,nodev", "tmpfs", path)
            own.append(path)
    for path in spec["hide"]:
        mount("-t", "tmpfs", "-o", "mode=0755,nodev", "tmpfs", path)
    for index, bind in enumerate(spec["binds"]):
        held = os.path.join(stage, str(index))
        os.makedirs(bind["path"], mode=0o755, exist_ok=True)
        mount("--move", held, bind["path"])
        mount("-o", "remount,bind,nodev" + (",ro" if bind["readOnly"] else ""), bind["path"])
        if not bind["readOnly"]:
            own.append(bind["path"])
        os.rmdir(held)
    for name in DEVICES:
        os.unlink(os.path.join(stage, name))
    os.rmdir(stage)
    # A directory of a bound one that the sandbox is not to read.
    for path in spec["empty"]:
        mount("-t", "tmpfs", "-o", "mode=0755,ro,nodev", "tmpfs", path)

    loopback_up()
    # The places inside that are not read-only, for whoever checks the sandbox.
    sys.stdout.write("ready " + json.dumps(own) + "\n")
    sys.stdout.flush()

    # Process 1 of a process namespace gets a signal from outside only if it handles it.
    signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
    while True:
        try:
            os.wait()
        except ChildProcessError:
            signal.pause()


class Refused(Exception):
    """What `enter` was given is not something it starts."""


def program_of(command, env):
    """The file a start of `command` with `env` would run, or `Refused`.

    What a start would not take, or would not find, is refused here, before anything has said
    that the command was started.
    """
    if not command or not command[0]:
        raise Refused("no program")
    if any("\0" in part for part in command):
        raise Refused("not an argument")
    for name, value in env.items():
        if not name or "=" in name or "\0" in name or "\0" in value:
            raise Refused("not an environment variable")
    name = command[0]
    if "/" in name:
        candidates = [name]
    else:
        # Looked for as a start looks: in the path the command is given, not in this step's.
        candidates = [os.path.join(place or ".", name) for place in env.get("PATH", os.defpath).split(os.pathsep)]
    for candidate in candidates:
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    raise Refused("no program of that name that this account may run")


def enter(args, telling=False):
    try:
        os.closerange(4 if telling else 3, 1 << 20)
        if telling:
            # Closed by the start of the command: the command is never given it.
            fcntl.fcntl(TOLD, fcntl.F_SETFD, fcntl.FD_CLOEXEC)
        cwd, count = args[0], int(args[1])
        if count < 0 or len(args) < 2 + count:
            raise Refused("not an environment")
        entries = args[2 : 2 + count]
        if any("=" not in entry for entry in entries):
            raise Refused("not an environment variable")
        env = dict(entry.split("=", 1) for entry in entries)
        command = args[2 + count :]
        try:
            os.setsid()
        except PermissionError:
            pass  # already leads a session
        os.chdir(cwd)
        # Looked at from the command's own directory, where a start looks: a program or a
        # place of its path that is given relative to it is found there and nowhere else.
        program = program_of(command, env)
        if telling:
            os.write(TOLD, b"exec\n")
        os.execve(program, command, env)
    except BaseException as error:  # every way of not starting, not only the system's errors
        # The command was never started, whatever kept it from starting: said with a status of
        # its own, as the launcher does, and after anything that was said before.
        if telling:
            try:
                os.write(TOLD, b"failed\n")
            except OSError:
                pass  # nothing to say it on: the caller reads no "exec" alone either way
        if isinstance(error, OSError):
            reason = error.strerror
        elif isinstance(error, Refused):
            reason = str(error)
        else:
            reason = type(error).__name__
        try:
            sys.stderr.write(f"enter: {reason}\n")
        except OSError:
            pass
        os._exit(NOT_STARTED)


if __name__ == "__main__":
    if sys.argv[1] == "init":
        with open(sys.argv[2], encoding="utf-8") as file:
            init(json.load(file))
    elif sys.argv[1] == "enter":
        enter(sys.argv[2:])
    elif sys.argv[1] == "enter-telling":
        enter(sys.argv[2:], telling=True)
    else:
        sys.exit(f"unknown part {sys.argv[1]!r}")
