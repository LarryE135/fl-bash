# @category: read
# @exit: 0
# @platform: any
read -r x; printf '%s' "$x" | od -c | head -1
