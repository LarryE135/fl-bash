# @category: crlf
# @exit: 0
# @platform: windows
printf 'a\r\nb\r\n' > f; sed 's/\r$//' f | od -An -c | tr -s ' ' 
