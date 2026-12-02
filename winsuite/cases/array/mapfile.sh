# @category: array
# @exit: 0
# @platform: any
mapfile -t lines < <(printf 'l1\nl2\nl3\n'); echo ${#lines[@]} "${lines[2]}"
