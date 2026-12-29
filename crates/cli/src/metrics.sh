# Fixed read-only Linux probe. No inventory fields are interpolated.
export LC_ALL=C
cpu() {
    awk '/^cpu / {printf "%.0f %.0f", $2+$3+$4+$5+$6+$7+$8+$9, $5+$6; exit}' /proc/stat
}
before=$(cpu)
sleep 1
after=$(cpu)
busy=$(echo "$before $after" | awk 'NF==4 && $3>$1 {printf "%.0f", 100*(1-($4-$2)/($3-$1))}')
ram=$(awk '/^MemTotal:/ {t=$2} /^MemAvailable:/ {a=$2; seen=1} END {if(t && seen) printf "%.0f",100*(1-a/t)}' /proc/meminfo)
disk=$(df -Pk /var | awk 'NR==2 {sub(/%$/, "", $5); print $5}')
printf 'muster %s %s %s\n' "${busy:--}" "${ram:--}" "${disk:--}"
