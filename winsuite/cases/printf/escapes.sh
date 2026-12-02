# @category: printf
# @exit: 0
# @platform: any
printf 'a\tb\nc\\d\x41\101\n' | od -c | head -2
