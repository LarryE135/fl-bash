# @category: sed
# @exit: 0
# @platform: any
printf 'a  \nb\t\n' | sed 's/[[:space:]]*$//' | od -c | head -2
