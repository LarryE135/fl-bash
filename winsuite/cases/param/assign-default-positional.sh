# @category: param
# @exit: 0
# @platform: any
f(){ echo "${1:-none}" "${2-unset}"; }; f; f "" x
