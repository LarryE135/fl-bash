# @category: quoting
# @exit: 0
# @platform: any
s=$'x y\nz'"'"; eval "t=${s@Q}"; [ "$s" = "$t" ] && echo ok; echo ${s@Q}
