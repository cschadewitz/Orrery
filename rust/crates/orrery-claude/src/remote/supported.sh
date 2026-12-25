[ -n "${BASH_VERSION:-}" ] && [ -r /proc/self/environ ] && command -v flock >/dev/null 2>&1 || exit @UNSUPPORTED@
