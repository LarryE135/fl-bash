# @category: param
# @exit: 0
# @platform: any
p=/usr/local/lib/libfoo.so.1; echo ${p#*/} ${p##*/} ${p%.*} ${p%%.*}
