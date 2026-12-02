# @category: crlf
# @exit: 0
# @platform: windows
printf 'x\r\n' > f; cat f | od -An -c | tr -s ' ' 
