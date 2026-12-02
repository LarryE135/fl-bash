# @category: quoting
# @exit: 0
# @platform: any
s=$'a b\tc\'d"e$f'; q=$(printf %q "$s"); eval "t=$q"; [ "$s" = "$t" ] && echo same
