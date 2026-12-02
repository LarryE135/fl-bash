# @category: utf8
# @exit: 0
# @platform: any
echo 中文ab | awk '{print length($0), substr($0, 2, 2)}' 
