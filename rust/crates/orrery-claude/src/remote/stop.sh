exec 9>>"$orrery_lk" || exit @REFUSED@
flock -w @LOCK_WAIT@ 9 || exit @BUSY@
orrery_stop
