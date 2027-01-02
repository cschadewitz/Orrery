orrery_k=@LAUNCH_VARIABLE@=@TOKEN@
orrery_sf="$orrery_d/@TOKEN@.state"
orrery_lk="$orrery_d/@TOKEN@.lock"
orrery_kp="$orrery_d/@TOKEN@.leave"
orrery_mine() { tr '\000' '\n' < "/proc/$1/environ" 2>/dev/null | grep -qxF "$orrery_k"; }
orrery_own() {
  for orrery_e in /proc/[0-9]*; do
    orrery_q=${orrery_e#/proc/}
    orrery_mine "$orrery_q" && printf '%s\n' "$orrery_q"
  done
  return 0
}
orrery_reap() {
  orrery_i=0
  while :; do
    orrery_any=
    for orrery_q in $(orrery_own); do
      orrery_any=1
#: The marker is read again right before the signal: a pid reused since the scan is not ours.
      orrery_mine "$orrery_q" && kill -9 "$orrery_q" 2>/dev/null
    done
    [ -z "$orrery_any" ] && return 0
    orrery_i=$((orrery_i + 1))
    [ "$orrery_i" -gt 50 ] && return @SURVIVED@
    sleep 0.1
  done
}
orrery_up() { IFS=' .' read -r orrery_u orrery_cs _ < /proc/uptime; orrery_u=$orrery_u$orrery_cs; }
#: Absent is the only empty state; a record that cannot be read, is cut short (no newline)
#: or is not one of the states is `invalid` and fails the read.
orrery_state() {
  orrery_st=; orrery_sp=; orrery_ss=; orrery_rest=
  [ -e "$orrery_sf" ] || [ -L "$orrery_sf" ] || return 0
  if { IFS=' ' read -r orrery_st orrery_sp orrery_ss orrery_rest < "$orrery_sf"; } 2>/dev/null; then
    case "$orrery_st:$orrery_sp:$orrery_ss:$orrery_rest" in
      starting:::|stopping:::|stopped:::|done:::) return 0 ;;
      admitted:?*:?*:|running:?*:?*:|stopping:?*:?*:)
        case $orrery_sp$orrery_ss in *[!0-9]*) ;; *) return 0 ;; esac ;;
    esac
  fi
  orrery_st=invalid; orrery_sp=; orrery_ss=
  return @STATE@
}
#: Replaced whole by a rename, so a reader sees the old record or the new one, never a part.
orrery_set() { printf '%s\n' "$1" > "$orrery_sf.new" && mv -f "$orrery_sf.new" "$orrery_sf"; }
#: Field 22 of /proc/<pid>/stat, the start time, is the 20th after the command name.
orrery_ident() {
  orrery_z=
  { read -r orrery_z < "/proc/$1/stat"; } 2>/dev/null || return 1
  orrery_z=${orrery_z##*) }
  set -f; set -- $orrery_z; set +f
  [ "$1" = Z ] && return 1
  orrery_id=${20}
}
orrery_is() { [ -n "$1" ] && orrery_ident "$1" && [ "$orrery_id" = "$2" ]; }
orrery_settle() {
  orrery_j=0
  while orrery_is "$1" "$2" && ! orrery_mine "$1"; do
    orrery_j=$((orrery_j + 1))
    [ "$orrery_j" -gt @ADMIT_TRIES@ ] && return @SURVIVED@
    sleep 0.1
  done
  return 0
}
orrery_stop() {
#: A record that cannot be read names no admitted process: what is marked is killed, and
#: the stop stays unconfirmed.
  if ! orrery_state; then orrery_reap; return @STATE@; fi
  case $orrery_st in
#: Nothing admitted: no process may start claude, and none will be allowed to now.
    ''|starting) if ! orrery_set stopped; then orrery_reap; return @STATE@; fi
      orrery_reap && return 0
      orrery_set stopping; return @SURVIVED@ ;;
    done|stopped) orrery_reap && return 0
      orrery_set stopping; return @SURVIVED@ ;;
  esac
#: admitted, running or stopping: the one process that could still start claude is known.
  orrery_c="$orrery_sp $orrery_ss"
  if ! orrery_set "stopping $orrery_c"; then orrery_settle $orrery_c; orrery_reap; return @STATE@; fi
  orrery_settle $orrery_c && orrery_reap || return @SURVIVED@
  orrery_set stopped || return @STATE@
  return 0
}
orrery_leave() {
  orrery_state
  case $orrery_st in done) return 0 ;; running) ;; *) orrery_stop; return ;; esac
  orrery_i=0
  while orrery_is "$orrery_sp" "$orrery_ss"; do
    [ "$orrery_i" -eq 0 ] && kill -15 "$orrery_sp" 2>/dev/null
    [ "$orrery_i" -ge @LEAVE_TERM@ ] && kill -9 "$orrery_sp" 2>/dev/null
    [ "$orrery_i" -ge @LEAVE_KILL@ ] && return @SURVIVED@
    orrery_i=$((orrery_i + 1))
    sleep 0.1
  done
  orrery_set done || return @STATE@
}
