# @category: cond
# @exit: 0
# @platform: any
export LC_ALL=C.UTF-8; [[ 中文abc =~ ^(..)abc$ ]] && echo "${BASH_REMATCH[1]}"
