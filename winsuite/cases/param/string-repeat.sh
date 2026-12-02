# @category: param
# @exit: 0
# @platform: any
printf -v s '%*s' 5 ''; echo "[${s// /=}]"
