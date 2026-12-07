/**
 * The helper Orrery runs on an SSH host for its own `fs/*` I/O there (#1032), when the host has
 * `python3`: the Python source below is sent over the ssh connection at each session start
 * (`OWNED_FS_HELPER_BOOTSTRAP` reads it from stdin) and run with `python3 -I -u`. Nothing is
 * installed on the host or left behind. It uses the standard library only.
 *
 * It mirrors `owned-fs-io.ts` on the host: the target is resolved physically (the same algorithm
 * as `physicalPath`), an existing file is bound by `dev:ino` and checked on the open descriptor
 * (`O_NOFOLLOW | O_NONBLOCK | O_NOCTTY`) before any byte, and a new file is created through
 * descriptors from the checked anchor (`mkdir`/`open` with `dir_fd`, a same-device check, then
 * `O_CREAT | O_EXCL`). Answers carry the same codes as the native addon: 1 not dispatched,
 * 2 failed without effect, 3 effect unknown. The directories it makes for a new file are checked
 * only for type and device, which does not show the tree stayed inside the roots, so such a
 * write is recorded `unbound` (`acp-session.ts`); everything else it does is `bound`.
 *
 * Protocol: one JSON object per line each way. The helper first writes
 * `{"hello": 1, "usable": bool}`; `usable` is false where `dir_fd` or `O_NOFOLLOW` is missing,
 * and such a host is treated as having no helper.
 */

/** The `python3 -c` program: reads the helper's length, then the helper, from stdin, and runs it. */
export const OWNED_FS_HELPER_BOOTSTRAP =
  'import sys;n=int(sys.stdin.buffer.readline());exec(compile(sys.stdin.buffer.read(n),"orrery-owned-fs","exec"))';

export const OWNED_FS_HELPER_SCRIPT = String.raw`# Orrery's own fs/* executor on an SSH host, bound to the file it was authorized for (#1032).
# Sent over ssh at each session start and run by python3 -I; nothing is installed. It speaks
# one JSON object per line on stdin/stdout and mirrors owned-fs-io.ts: an existing file is bound
# by dev:ino and checked on the open descriptor; a new file is created through descriptors
# from the checked anchor (dir_fd), never by a name looked up again from the root.
import base64, errno, json, os, stat, sys

NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
SAFE = NOFOLLOW | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOCTTY", 0) | getattr(os, "O_CLOEXEC", 0)
DIRECTORY = getattr(os, "O_DIRECTORY", 0)
MAX_HOPS = 40


class Unresolvable(Exception):
    pass


class Refused(Exception):
    """code 1 not dispatched, 2 failed without effect, 3 effect unknown"""

    def __init__(self, code, message):
        Exception.__init__(self, message)
        self.code = code


def ident(st):
    return None if st.st_ino == 0 else "%d:%d" % (st.st_dev, st.st_ino)


def realpath_strict(path):
    os.stat(path)  # absence raises FileNotFoundError
    return os.path.realpath(path)


def physical(path, hops=0):
    rest = []
    head = path
    while True:
        try:
            return os.path.join(realpath_strict(head), *rest)
        except FileNotFoundError:
            pass
        except OSError as e:
            raise Unresolvable(str(e))
        try:
            st = os.lstat(head)
        except FileNotFoundError:
            st = None
        except OSError as e:
            raise Unresolvable(str(e))
        if st is not None and stat.S_ISLNK(st.st_mode):
            if hops >= MAX_HOPS:
                raise Unresolvable("too many links")
            link = os.readlink(head)
            target = link if os.path.isabs(link) else os.path.dirname(head) + "/" + link
            return physical(target if not rest else target + "/" + "/".join(rest), hops + 1)
        if st is not None:
            raise Unresolvable("present yet unresolvable")
        parent = os.path.dirname(head)
        if parent == head:
            return os.path.join(head, *rest)
        rest.insert(0, os.path.basename(head))
        head = parent


def identity_now(path):
    try:
        return ident(os.stat(path))
    except OSError:
        return None


def op_resolve(req):
    try:
        io = physical(os.path.normpath(req["path"]))
        for root in req["roots"]:
            proot = physical(os.path.normpath(root))
            rel = os.path.relpath(io, proot)
            if rel == "." or (not rel.startswith("..") and not os.path.isabs(rel)):
                as_written = root if rel == "." else os.path.join(root, rel)
                return {"target": {"ok": True, "io": io, "asWritten": as_written}, "binding": bind(io)}
        return {"target": {"ok": False, "reason": "outside"}}
    except Unresolvable:
        return {"target": {"ok": False, "reason": "unresolvable"}}


def bind(io):
    anchor = io
    while True:
        try:
            st = os.stat(anchor)
        except FileNotFoundError:
            if os.path.dirname(anchor) == anchor:
                return None
            anchor = os.path.dirname(anchor)
            continue
        except OSError:
            return None
        if not (stat.S_ISREG(st.st_mode) if anchor == io else stat.S_ISDIR(st.st_mode)):
            return None
        i = ident(st)
        return None if i is None else {"io": io, "exists": anchor == io, "anchor": anchor, "identity": i}


def op_still_bound(req):
    b = req["binding"]
    try:
        same = physical(os.path.normpath(req["path"])) == b["io"]
    except Unresolvable:
        same = False
    ok = same and identity_now(b["anchor"]) == b["identity"] and (b["exists"] or identity_now(b["io"]) is None)
    return {"bound": ok}


def open_bound(b, flags, changed, single_link=False):
    try:
        before = os.lstat(b["io"])
    except FileNotFoundError:
        raise Refused(1, changed)
    except OSError as e:
        raise Refused(2, str(e))
    if not stat.S_ISREG(before.st_mode) or ident(before) != b["identity"]:
        raise Refused(1, changed)
    try:
        fd = os.open(b["io"], flags | SAFE)
    except OSError as e:
        if e.errno in (errno.ELOOP, errno.ENOENT, errno.ENXIO):
            raise Refused(1, changed)
        raise Refused(2, str(e))
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or ident(st) != b["identity"] or (single_link and st.st_nlink != 1):
            raise Refused(1, changed)
    except BaseException:
        os.close(fd)
        raise
    return fd


def op_read(req):
    b = req["binding"]
    if not b["exists"]:
        if not os.path.lexists(b["io"]):
            return {"missing": True}
        raise Refused(1, "a file appeared before it was read")
    fd = open_bound(b, os.O_RDONLY, "the file changed before it was read", req.get("singleLink", False))
    try:
        limit = req.get("maxBytes")
        if limit is not None and os.fstat(fd).st_size > limit:
            return {"tooLarge": True}
        chunks = []
        total = 0
        while True:
            want = 1 << 20 if limit is None else min(1 << 20, limit + 1 - total)
            if want <= 0:
                break
            data = os.read(fd, want)
            if not data:
                break
            chunks.append(data)
            total += len(data)
        if limit is not None and total > limit:
            return {"tooLarge": True}
        return {"content": base64.b64encode(b"".join(chunks)).decode("ascii")}
    finally:
        os.close(fd)


def write_all(fd, data):
    at = 0
    while at < len(data):
        n = os.write(fd, data[at:])
        if n <= 0:
            raise OSError("the write stopped before all of the content was written")
        at += n


def op_write(req):
    b = req["binding"]
    data = base64.b64decode(req["content"])
    if b["exists"]:
        fd = open_bound(b, os.O_WRONLY, "the file changed before it was written")
        try:
            os.ftruncate(fd, 0)
            write_all(fd, data)
        except OSError as e:
            raise Refused(3, str(e))
        finally:
            os.close(fd)
        return {}
    return create(b, data)


def create(b, data):
    names = []
    d = os.path.dirname(b["io"])
    while d != b["anchor"]:
        if os.path.dirname(d) == d:
            raise Refused(1, "the file is not under the directory it was authorized for")
        names.insert(0, os.path.basename(d))
        d = os.path.dirname(d)
    try:
        dfd = os.open(b["anchor"], os.O_RDONLY | DIRECTORY | NOFOLLOW)
    except OSError as e:
        if e.errno in (errno.ENOENT, errno.ENOTDIR, errno.ELOOP):
            raise Refused(1, "the directory changed before the file was created")
        raise Refused(2, str(e))
    made = False

    def refuse(message):
        raise Refused(3 if made else 1, message)

    try:
        anchor = os.fstat(dfd)
        if not stat.S_ISDIR(anchor.st_mode) or ident(anchor) != b["identity"]:
            refuse("the directory changed before the file was created")
        for name in names:
            try:
                os.mkdir(name, 0o777, dir_fd=dfd)
            except FileExistsError:
                refuse("a directory appeared before the file was created")
            except OSError as e:
                raise Refused(3 if made else 2, str(e))
            made = True
            try:
                nfd = os.open(name, os.O_RDONLY | DIRECTORY | NOFOLLOW, dir_fd=dfd)
            except OSError as e:
                raise Refused(3, "a directory made for the file could not be opened: %s" % e)
            st = os.fstat(nfd)
            if not stat.S_ISDIR(st.st_mode) or st.st_dev != anchor.st_dev:
                os.close(nfd)
                raise Refused(3, "what was opened in place of a directory made for the file is not that directory")
            os.close(dfd)
            dfd = nfd
        try:
            fd = os.open(os.path.basename(b["io"]), os.O_WRONLY | os.O_CREAT | os.O_EXCL | SAFE, 0o666, dir_fd=dfd)
        except (FileExistsError, OSError) as e:
            if isinstance(e, FileExistsError) or getattr(e, "errno", None) == errno.ELOOP:
                refuse("a file appeared before it was created")
            raise Refused(3 if made else 2, str(e))
        try:
            write_all(fd, data)
        except OSError as e:
            raise Refused(3, str(e))
        finally:
            os.close(fd)
        return {}
    finally:
        os.close(dfd)


OPS = {"resolve": op_resolve, "stillBound": op_still_bound, "read": op_read, "write": op_write}


def main():
    usable = os.open in os.supports_dir_fd and os.mkdir in os.supports_dir_fd and NOFOLLOW != 0
    out = sys.stdout
    out.write(json.dumps({"hello": 1, "usable": usable}) + "\n")
    out.flush()
    for line in sys.stdin:
        req = json.loads(line)
        try:
            res = OPS[req["op"]](req)
        except Refused as e:
            res = {"code": e.code, "message": str(e)}
        except Exception as e:  # anything unexpected: effect unknown for a write, an error for the rest
            res = {"code": 3 if req.get("op") == "write" else 2, "message": "%s: %s" % (type(e).__name__, e)}
        res["id"] = req["id"]
        out.write(json.dumps(res) + "\n")
        out.flush()


main()
`;
