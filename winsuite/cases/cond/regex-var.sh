# @category: cond
# @exit: 0
# @platform: any
re='^([a-z]+)@([a-z.]+)$'; [[ user@ex.com =~ $re ]] && echo "${BASH_REMATCH[2]}"
