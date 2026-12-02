# @category: agent
# @exit: 0
# @platform: any
head -c 1500 /dev/zero > f; s=$(wc -c < f); [ "$s" -gt 1024 ] && echo "big: $s bytes"
