# @category: cond
# @exit: 0
# @platform: any
[[ "v1.22.333" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] && echo "${BASH_REMATCH[@]:1}"
