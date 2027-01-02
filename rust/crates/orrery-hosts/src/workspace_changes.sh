
umask 077
exec 3<&0 </dev/null 2>/dev/null
root=$1 base=$2 link=$3 tmp= job= main=$$
trap '[ -z "$tmp" ] || rm -rf -- "$tmp"' EXIT
trap '[ -z "$job" ] || kill "$job"; exit 1' HUP INT TERM
(read -r _ <&3; kill -TERM "$main") >/dev/null &
watch=$!
word() { printf '\0%s\0' "$1"; }
end() { word "$1"; kill "$watch"; exit 0; }
printf '\norrery-changes\n'
cd -P -- "$root" || end gone
if [ "$link" != link ]; then [ ! -h "$root" ] && [ "$root" -ef . ] || end gone; fi
root=$PWD
if [ -d .git ]; then dir=$root/.git
elif [ -f .git ]; then
  IFS= read -r dir <.git || end no-git
  dir=${dir#gitdir: }
  case $dir in /*) ;; *) dir=$root/$dir ;; esac
else end no-git; fi
common=$dir
if [ -f "$dir/commondir" ]; then
  IFS= read -r common <"$dir/commondir"
  case $common in /*) ;; *) common=$dir/$common ;; esac
fi
tmp=$(mktemp -d) || end failed
own=$tmp/git
mkdir "$own" "$own/objects" "$own/refs" || end failed
echo 'ref: refs/heads/none' >"$own/HEAD"
{
  case $base in
    ????????????????????????????????????????) printf '[core]\nrepositoryformatversion = 0\n' ;;
    *) printf '[extensions]\nobjectformat = sha256\n[core]\nrepositoryformatversion = 1\n' ;;
  esac
  printf 'bare = false\n'
} >"$own/config"
quiet() {
  exec env -i PATH="$PATH" HOME="$tmp" LC_ALL=C GIT_DIR="$own" GIT_WORK_TREE="$root" GIT_INDEX_FILE="$dir/index" \
    GIT_OBJECT_DIRECTORY="$common/objects" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ATTR_NOSYSTEM=1 \
    GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1 GIT_NO_REPLACE_OBJECTS=1 GIT_TERMINAL_PROMPT=0 GIT_PAGER=cat "$@"
}
for key in fileMode symlinks; do
  [ -f "$common/config" ] || break
  value=$(quiet git config --file "$common/config" --type=bool --get "core.$key") || continue
  case $value in true | false) printf '%s = %s\n' "$key" "$value" >>"$own/config" ;; esac
done
mine=$(env GIT_DIR="$own" git config --global --type=path --get core.excludesFile) ||
  mine=${XDG_CONFIG_HOME:-$HOME/.config}/git/ignore
run() {
  quiet "$@" &
  job=$!
  wait "$job"
  code=$?
  job=
}
run git diff-index --name-only -z --no-renames --no-ext-diff --no-textconv --ignore-submodules=all \
  --diff-filter=d "$base" --
[ "$code" = 0 ] || word changed
set -- --exclude-per-directory=.gitignore
[ ! -f "$common/info/exclude" ] || set -- "$@" --exclude-from="$common/info/exclude"
[ ! -f "$mine" ] || set -- "$@" --exclude-from="$mine"
run git ls-files --others -z "$@"
[ "$code" = 0 ] || word untracked
[ ! -f .gitmodules ] || word nested
end end
