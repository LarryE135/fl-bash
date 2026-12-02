# @category: ifs
# @exit: 0
# @platform: any
old=$IFS; IFS=$'\n'; lines=($(printf 'a b\nc d\n')); IFS=$old; echo ${#lines[@]} "${lines[1]}"
