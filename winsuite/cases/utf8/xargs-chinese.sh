# @category: utf8
# @exit: 0
# @platform: any
printf '甲\n乙\n' | xargs -I{} echo "项:{}"
