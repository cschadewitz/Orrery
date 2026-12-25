@SUPPORTED@
orrery_d="$HOME/.cache/orrery/codex-app-server"
(umask 077 && mkdir -p "$orrery_d") || exit @REFUSED@
@SUPERVISOR@
exec 9>>"$orrery_lk" || exit @REFUSED@
flock -w @LOCK_WAIT_S@ 9 || exit @BUSY@
orrery_stop
