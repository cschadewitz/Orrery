orrery_hb="$orrery_d/@TOKEN@.beat"
orrery_eof="$orrery_d/@TOKEN@.eof"
#: The relay: Orrery's lines to claude, its heartbeat dropped, each line read (heartbeat or
#: not) recorded as a beat (elapsed time). It decides nothing and is never signalled: it ends
#: when the input ends (recorded for the watchdog), when claude stops taking input, or once
#: the launch is done or stopped.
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
      if [ "$orrery_line" = @LEAVE@ ]; then : > "$orrery_kp"; continue; fi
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
flock -w @LOCK_WAIT@ 9 || exit @REFUSED@
orrery_state || exit @REFUSED@
case $orrery_st in stopped|stopping) exit @STOPPED@ ;; '') ;; *) exit @REFUSED@ ;; esac
orrery_up; printf '%s\n' "$orrery_u" > "$orrery_hb" || exit @REFUSED@
orrery_set starting || exit @REFUSED@
trap : HUP INT TERM
#: The watchdog, apart from the relay so a relay blocked on a claude that stopped reading
#: cannot hold it: no beat for the timeout, or the grace over after the input ended, and the
#: launch is stopped under the lock (its own descriptor, so the lock is really taken). It only
#: ever signals through orrery_reap and orrery_leave.
(
  exec </dev/null >/dev/null 2>&1 8>>"$orrery_lk"
  while :; do
    orrery_state
    case $orrery_st in done|stopped) exit 0 ;; esac
    orrery_up; orrery_w=
    if [ -f "$orrery_eof" ]; then
      read -r orrery_w < "$orrery_eof"; orrery_lim=@GRACE@
    else
      read -r orrery_w < "$orrery_hb"; orrery_lim=@TIMEOUT@
    fi
#: A stop not confirmed yet (or a record that cannot be read) is tried again every second; a
#: beat file read while it is rewritten reads empty, and that round is skipped.
    case $orrery_st in stopping|invalid) orrery_w=0 ;; esac
    case $orrery_w in ''|*[!0-9]*) sleep 1; continue ;; esac
    if [ $((orrery_u - orrery_w)) -ge "$orrery_lim" ] && flock -w @LOCK_WAIT@ 8; then
      if [ -e "$orrery_kp" ]; then orrery_leave; else orrery_stop; fi && exit 0
      flock -u 8
    fi
    sleep 1
  done
) 9>&- &
exec 3<&0 </dev/null
#: claude's input from the relay through a process substitution, so wait waits for claude
#: alone; fd 3 closed for claude only after the relay, expanded first, took it. Neither
#: keeps the lock's descriptor.
#: The process that becomes claude waits until the state names it (pid and start time),
#: so nothing starts claude before the stop could know which process to watch; anything
#: else (a stop, or no admission within the bound) ends it before claude starts.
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
#: Not admitted: the state stays `starting`, and the process, never let start claude, is killed.
if ! orrery_set "admitted $orrery_p $orrery_ps"; then kill -9 "$orrery_p" 2>/dev/null; wait "$orrery_p"; exit @REFUSED@; fi
orrery_i=0
until orrery_mine "$orrery_p" || ! orrery_is "$orrery_p" "$orrery_ps"; do
  orrery_i=$((orrery_i + 1))
#: Still not claude: it is the shell's own child, not yet waited for, so its pid is its own.
  if [ "$orrery_i" -gt @ADMIT_TRIES@ ]; then kill -9 "$orrery_p" 2>/dev/null; break; fi
  sleep 0.1
done
#: Not recorded as running: the state still names it as admitted, and it is ended here.
orrery_set "running $orrery_p $orrery_ps" || kill -9 "$orrery_p" 2>/dev/null
flock -u 9
trap - HUP INT TERM
wait "$orrery_p"
orrery_x=$?
#: The end, under the lock: what claude left is stopped and checked gone, then done. After a
#: normal close it is left, and a launch that Orrery's own close took to done is over already.
flock -w @LOCK_WAIT@ 9 || exit "$orrery_x"
orrery_was=
if orrery_state && [ "$orrery_st" = running ]; then
  orrery_was=running
  if [ -e "$orrery_kp" ]; then orrery_set done
  else orrery_reap && orrery_set done || orrery_set "stopping $orrery_sp $orrery_ss"; fi
elif [ "$orrery_st" != done ]; then
  orrery_stop
fi
flock -u 9
[ "$orrery_was" = running ] || exit @STOPPED@
exit "$orrery_x"
