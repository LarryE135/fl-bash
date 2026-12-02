# @category: utf8
# @exit: 0
# @platform: any
[[ 订单号：12345 =~ ([0-9]+) ]] && echo ${BASH_REMATCH[1]}; [[ 中 =~ ^.$ ]] && echo one-char
