# @category: quoting
# @exit: 0
# @platform: any
x="it's"; echo "$x" '"$x"' "'$x'"; echo "$(echo "inner \"q\"")"
