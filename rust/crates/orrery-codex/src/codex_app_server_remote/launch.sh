@SUPPORTED@
orrery_env() {
  while IFS= read -r orrery_l; do
    [ "$orrery_l" = @ENV_END@ ] && return 0
    orrery_n=${orrery_l%% *}
    case $orrery_n in @NAMES@) ;; *) return 1 ;; esac
    orrery_v=$(printf '%s' "${orrery_l#* }" | base64 -d && printf x) || return 1
    export "$orrery_n=${orrery_v%x}" || return 1
  done
  return 1
}
orrery_env || exit @REFUSED@
unset -f orrery_env; unset orrery_l orrery_n orrery_v
cd @CWD@ 2>/dev/null || exit @CWD_MISSING@
#: The file itself, found as the remote login shell finds the command: what is checked, and
#: what is started.
orrery_cmd=$(command -v -- @COMMAND@ 2>/dev/null) || exit @MISSING@
case $orrery_cmd in /*) ;; *) exit @MISSING@ ;; esac
orrery_exe=$(readlink -f -- "$orrery_cmd" 2>/dev/null) || exit @MISSING@
[ -f "$orrery_exe" ] || exit @MISSING@
@CHECKS@
orrery_report
IFS= read -r orrery_go || exit @REFUSED@
[ "$orrery_go" = @GO@ ] || exit @REFUSED@
[ -n "${orrery_xh:-}" ] || exit @REFUSED@
orrery_d="$HOME/.cache/orrery/codex-app-server"
(umask 077 && mkdir -p "$orrery_d") || exit @REFUSED@
@TIDY@
@SUPERVISOR@
orrery_hb="$orrery_d/@TOKEN@.beat"
orrery_eof="$orrery_d/@TOKEN@.eof"
orrery_relay() {
  orrery_buf=
  while :; do
    IFS= read -r -t 1 orrery_line
    orrery_r=$?
    if [ "$orrery_r" -eq 0 ]; then
      orrery_up; printf '%s\n' "$orrery_u" > "$orrery_hb"
      orrery_line=$orrery_buf$orrery_line
      orrery_buf=
      [ "$orrery_line" = @PING@ ] && continue
      printf '%s\n' "$orrery_line" || return 1
    elif [ "$orrery_r" -gt 128 ]; then
      if [ -n "$orrery_line" ]; then orrery_buf=$orrery_buf$orrery_line; orrery_up; printf '%s\n' "$orrery_u" > "$orrery_hb"; fi
      orrery_state
      case $orrery_st in done|stopped) return 1 ;; esac
    else
      orrery_line=$orrery_buf$orrery_line
      [ -n "$orrery_line" ] && printf '%s' "$orrery_line"
      orrery_up; printf '%s\n' "$orrery_u" > "$orrery_eof"
      return 0
    fi
  done
}
#: Admission, under the lock.
exec 9>>"$orrery_lk" || exit @REFUSED@
flock -w @LOCK_WAIT_S@ 9 || exit @REFUSED@
orrery_state || exit @REFUSED@
case $orrery_st in stopped|stopping) exit @STOPPED@ ;; '') ;; *) exit @REFUSED@ ;; esac
orrery_up; printf '%s\n' "$orrery_u" > "$orrery_hb" || exit @REFUSED@
orrery_set starting || exit @REFUSED@
trap : HUP INT TERM
#: The watchdog.
(
  exec </dev/null >/dev/null 2>&1 8>>"$orrery_lk"
  while :; do
    orrery_state
    case $orrery_st in done|stopped) exit 0 ;; esac
    orrery_up; orrery_w=
    if [ -f "$orrery_eof" ]; then
      read -r orrery_w < "$orrery_eof"; orrery_lim=@GRACE_CS@
    else
      read -r orrery_w < "$orrery_hb"; orrery_lim=@TIMEOUT_CS@
    fi
    case $orrery_st in stopping|invalid) orrery_w=0 ;; esac
    case $orrery_w in ''|*[!0-9]*) sleep 1; continue ;; esac
    if [ $((orrery_u - orrery_w)) -ge "$orrery_lim" ] && flock -w @LOCK_WAIT_S@ 8; then
      orrery_stop && exit 0
      flock -u 8
    fi
    sleep 1
  done
) 9>&- &
exec 3<&0 </dev/null
#: The process that becomes Codex waits until the state names it, then runs the checked file.
(
  orrery_i=0
  until orrery_state && [ "$orrery_st" = admitted ] && [ "$orrery_sp" = "$BASHPID" ]; do
    case $orrery_st in starting|''|invalid) ;; *) exit @STOPPED@ ;; esac
    orrery_i=$((orrery_i + 1))
    [ "$orrery_i" -gt @ADMIT_TRIES@ ] && exit @REFUSED@
    sleep 0.1
  done
  export "$orrery_k"
  exec @RUN@
) < <(exec 2>/dev/null 9>&-; orrery_relay <&3) 3<&- 9>&- &
orrery_p=$!
exec 3<&-
orrery_ident "$orrery_p" || orrery_id=0
orrery_ps=$orrery_id
if ! orrery_set "admitted $orrery_p $orrery_ps"; then kill -9 "$orrery_p" 2>/dev/null; wait "$orrery_p"; exit @REFUSED@; fi
orrery_i=0
until orrery_mine "$orrery_p" || ! orrery_is "$orrery_p" "$orrery_ps"; do
  orrery_i=$((orrery_i + 1))
  if [ "$orrery_i" -gt @ADMIT_TRIES@ ]; then kill -9 "$orrery_p" 2>/dev/null; break; fi
  sleep 0.1
done
#: The binding: the started process runs the very file checked (same inode, same digest),
#: read from the kernel's view of it; otherwise it is killed before Orrery sends it anything.
orrery_unbound=1
if orrery_mine "$orrery_p" && orrery_hash "/proc/$orrery_p/exe" 2>/dev/null && [ "$orrery_h" = "$orrery_xh" ] && [ "$orrery_dev $orrery_ino" = "$orrery_xb" ]; then
  orrery_unbound=
else
  kill -9 "$orrery_p" 2>/dev/null
fi
orrery_set "running $orrery_p $orrery_ps" || { kill -9 "$orrery_p" 2>/dev/null; orrery_unbound=1; }
flock -u 9
trap - HUP INT TERM
[ -z "$orrery_unbound" ] && printf '@REPORT@ bound\n'
wait "$orrery_p"
orrery_x=$?
flock -w @LOCK_WAIT_S@ 9 || exit "$orrery_x"
orrery_was=
if orrery_state && [ "$orrery_st" = running ]; then
  orrery_was=running
  orrery_reap && orrery_set done || orrery_set "stopping $orrery_sp $orrery_ss"
else
  orrery_stop
fi
flock -u 9
[ -n "$orrery_unbound" ] && exit @UNBOUND@
[ "$orrery_was" = running ] || exit @STOPPED@
exit "$orrery_x"
