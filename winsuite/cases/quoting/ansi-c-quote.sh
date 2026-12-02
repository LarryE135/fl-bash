# @category: quoting
# @exit: 0
# @platform: any
printf '%s|' $'a\'b' $'c\\d' $'\cA' | od -An -c
