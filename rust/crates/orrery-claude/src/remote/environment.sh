#: The environment, from stdin, with builtins only; any other name or a bad line ends it.
orrery_env() {
  while IFS= read -r orrery_l; do
    [ "$orrery_l" = @ENV_END@ ] && return 0
    orrery_n=${orrery_l%% *}
    case $orrery_n in @ACCEPTED@) ;; *) return 1 ;; esac
    orrery_v=$(printf '%s' "${orrery_l#* }" | base64 -d && printf x) || return 1
    export "$orrery_n=${orrery_v%x}" || return 1
  done
  return 1
}
orrery_env || exit @REFUSED@
unset -f orrery_env; unset orrery_l orrery_n orrery_v
cd @CWD@ || exit @REFUSED@
command -v @COMMAND@ >/dev/null 2>&1 || exit @MISSING@
