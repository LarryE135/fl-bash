# @category: read
# @exit: 0
# @platform: any
while read -r n; do s=$((s+n)); done < <(seq 1 10); echo $s
