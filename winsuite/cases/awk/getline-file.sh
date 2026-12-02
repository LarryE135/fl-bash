# @category: awk
# @exit: 0
# @platform: any
printf 'one\ntwo\n' > f; awk 'BEGIN{while ((getline line < "f") > 0) n++; print n, line}' 
