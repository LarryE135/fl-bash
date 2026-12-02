# @category: crlf
# @exit: 0
# @platform: windows
printf 'one\r\ntwo\r\n' > f; grep -c o f
