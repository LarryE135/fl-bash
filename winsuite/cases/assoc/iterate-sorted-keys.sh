# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([b]=2 [a]=1 [c]=3); while read -r k; do echo "$k:${h[$k]}"; done < <(printf '%s\n' "${!h[@]}" | sort)
