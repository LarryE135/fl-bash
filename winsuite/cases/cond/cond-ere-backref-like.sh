# @category: cond
# @exit: 0
# @platform: any
s="key=value"; [[ $s =~ ^([^=]+)=(.*)$ ]] && echo "${BASH_REMATCH[1]} -> ${BASH_REMATCH[2]}"
