# A command hook run through `shell: sh` in the runner's tests (#1935): the shell runs this file as
# its script, which hands its arguments and stdin to hook.mjs. NODE_BIN comes from the hook's env.
exec "$NODE_BIN" "$(dirname -- "$0")/hook.mjs" "$@"
