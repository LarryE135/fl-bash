# @category: crlf
# @exit: 0
# @platform: windows
echo plain > f; od -An -c f | tr -s ' ' 
