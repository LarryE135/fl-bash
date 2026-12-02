# @category: read
# @exit: 0
# @platform: any
read -N 4 a; echo "[$a]" | od -c | head -1
