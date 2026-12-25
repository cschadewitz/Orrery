for orrery_f in "$orrery_d"/*.state; do
  [ -f "$orrery_f" ] || continue
  orrery_g=; read -r orrery_g _ < "$orrery_f"
  case $orrery_g in done|stopped) ;; *) continue ;; esac
  [ -n "$(find "$orrery_f" -mmin +1440 2>/dev/null)" ] && rm -f "${orrery_f%.state}".*
done
