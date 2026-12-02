# @category: cond
# @exit: 0
# @platform: any
[[ abc123 =~ [0-9]+ ]] && echo "${BASH_REMATCH[0]}"; [[ hello =~ ^h(el)(lo)$ ]] && echo "${BASH_REMATCH[1]}-${BASH_REMATCH[2]}"
