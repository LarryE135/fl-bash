# @category: crlf
# @exit: 0
# @platform: windows
printf 'a\r\nb\r\n' > f; while read -r l; do printf '%s|' "${l%$'\r'}"; done < f; echo
