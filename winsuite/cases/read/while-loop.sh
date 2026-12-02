# @category: read
# @exit: 0
# @platform: any
n=0; while read -r l; do n=$((n+1)); echo "$n:$l"; done; echo total $n
