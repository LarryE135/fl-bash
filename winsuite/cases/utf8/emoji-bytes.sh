# @category: utf8
# @exit: 0
# @platform: any
echo -n 😀 | od -An -tx1 | tr -s ' '; echo -n 😀 | wc -c
