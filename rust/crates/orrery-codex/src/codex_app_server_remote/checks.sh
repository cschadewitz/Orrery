orrery_b64() { printf '%s' "$1" | base64 -w0; }
#: The digest and inode of a file, read through one descriptor whose file is unchanged
#: (inode, size, modification and change times) across the read: orrery_h, orrery_dev, orrery_ino.
orrery_hash() {
  orrery_h=; orrery_dev=; orrery_ino=
  exec 4<"$1" || return 1
  orrery_i1=$(stat -L -c '%d %i %s %Y %Z' /proc/self/fd/4 2>/dev/null) || { exec 4<&-; return 1; }
  orrery_h=$(sha256sum <&4 2>/dev/null) || { exec 4<&-; return 1; }
  orrery_i2=$(stat -L -c '%d %i %s %Y %Z' /proc/self/fd/4 2>/dev/null)
  exec 4<&-
  [ -n "$orrery_i1" ] && [ "$orrery_i1" = "$orrery_i2" ] || return 1
  orrery_h=${orrery_h%% *}
  case $orrery_h in ''|*[!0-9a-f]*) return 1 ;; esac
  [ ${#orrery_h} -eq 64 ] || return 1
  orrery_dev=${orrery_i1%% *}; orrery_ino=${orrery_i1#* }; orrery_ino=${orrery_ino%% *}
}
orrery_report() {
  printf '@REPORT@ target %s %s\n' "$(uname -s)" "$(uname -m)"
  if orrery_hash "$orrery_exe" 2>/dev/null; then
    orrery_xh=$orrery_h; orrery_xb="$orrery_dev $orrery_ino"
    printf '@REPORT@ entry %s %s %s\n' "$(orrery_b64 "$orrery_exe")" "$orrery_h" "$orrery_xb"
  else
    printf '@REPORT@ entry unreadable\n'
  fi
  orrery_root=${orrery_exe%/*}; orrery_root=${orrery_root%/*}
  orrery_n=0
  for orrery_p in @PACKAGE_PATHS@; do
    orrery_w=$orrery_root; orrery_r=ok; orrery_rest=$orrery_p
    while [ -n "$orrery_rest" ]; do
      orrery_w=$orrery_w/${orrery_rest%%/*}
      case $orrery_rest in */*) orrery_rest=${orrery_rest#*/}; orrery_last= ;; *) orrery_rest=; orrery_last=1 ;; esac
      if [ -L "$orrery_w" ]; then orrery_r=notplain; break; fi
      if [ -n "$orrery_last" ]; then [ -f "$orrery_w" ] || { orrery_r=notplain; break; }
      else [ -d "$orrery_w" ] || { orrery_r=notplain; break; }; fi
    done
    if [ "$orrery_r" = ok ] && orrery_hash "$orrery_w" 2>/dev/null; then
      printf '@REPORT@ file %s ok %s\n' "$orrery_n" "$orrery_h"
    elif [ "$orrery_r" = ok ]; then printf '@REPORT@ file %s unreadable\n' "$orrery_n"
    else printf '@REPORT@ file %s notplain\n' "$orrery_n"; fi
    orrery_n=$((orrery_n + 1))
  done
#: Each bwrap on Codex's PATH, exactly the path Codex would look up: every hop root's alone.
  orrery_bw="ok"
  if [ -n "${PATH+x}" ]; then
    orrery_rest=$PATH:
    while [ -n "$orrery_rest" ]; do
      orrery_e=${orrery_rest%%:*}; orrery_rest=${orrery_rest#*:}
      case $orrery_e in /*) ;; *) orrery_bw="entry $(orrery_b64 "$orrery_e")"; break ;; esac
      case "$orrery_e/" in */./*|*/../*) orrery_bw="entry $(orrery_b64 "$orrery_e")"; break ;; esac
      orrery_c=$orrery_e
      while :; do case $orrery_c in */) orrery_c=${orrery_c%/} ;; *) break ;; esac; done
      orrery_c=$orrery_c/bwrap
      [ -e "$orrery_c" ] || [ -L "$orrery_c" ] || continue
      if ! command -v namei >/dev/null 2>&1 || ! orrery_nm=$(namei -mo -- "$orrery_c" 2>/dev/null); then
        orrery_bw="unchecked $(orrery_b64 "$orrery_c")"; break
      fi
      orrery_bad=
      while IFS= read -r orrery_ln; do
        case $orrery_ln in "f: "*) continue ;; esac
        set -f; set -- $orrery_ln; set +f
        case $1 in [-dlcbps][-r][-w][-xsS][-r][-w][-xsS][-r][-w][-xtT]) ;; *) orrery_bad=1; break ;; esac
        [ "$2" = root ] || { orrery_bad=1; break; }
        case $1 in l*) ;; ?????w*|????????w*) orrery_bad=1; break ;; esac
      done <<< "$orrery_nm"
      if [ -n "$orrery_bad" ]; then orrery_bw="unsafe $(orrery_b64 "$orrery_c")"; break; fi
    done
  fi
  printf '@REPORT@ bwrap %s\n' "$orrery_bw"
  if [ -n "${TMPDIR+x}" ]; then printf '@REPORT@ tmpdir %s\n' "$(orrery_b64 "$TMPDIR")"; else printf '@REPORT@ tmpdir -\n'; fi
#: Which kernel and mount namespace the host runs in: whether its paths are Orrery's own.
  printf '@REPORT@ host %s %s\n' "$(cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo -)" "$(orrery_b64 "$(readlink /proc/self/ns/mnt 2>/dev/null)")"
  printf '@REPORT@ cwd %s\n' "$(orrery_b64 "$(pwd -P)")"
  printf '@REPORT@ end\n'
}
