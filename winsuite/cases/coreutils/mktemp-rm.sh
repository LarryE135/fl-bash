# @category: coreutils
# @exit: 0
# @platform: any
f=$(mktemp); [ -f "$f" ] && echo made; rm "$f"; [ -e "$f" ] || echo gone; d=$(mktemp -d); [ -d "$d" ] && echo dir; rmdir "$d"
