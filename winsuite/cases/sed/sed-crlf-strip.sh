# @category: sed
# @exit: 0
# @platform: any
printf 'a\r\nb\r\n' | sed 's/\r$//' | od -c | head -1
