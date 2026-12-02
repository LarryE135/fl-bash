# @category: crlf
# @exit: 0
# @platform: windows
printf 'host=example\r\nport=80\r\n' > c.ini; while IFS='=' read -r k v; do v=${v%$'\r'}; echo "$k:[$v]"; done < c.ini
