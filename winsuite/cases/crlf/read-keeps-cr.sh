# @category: crlf
# @exit: 0
# @platform: windows
printf 'k\r\n' > f; read -r x < f; echo ${#x}
