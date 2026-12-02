# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([a]=z [b]=y [c]=x); printf '%s\n' "${h[@]}" | sort | tr '\n' ' '; echo
