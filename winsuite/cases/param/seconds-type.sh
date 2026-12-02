# @category: param
# @exit: 0
# @platform: any
[[ $SECONDS =~ ^[0-9]+$ ]] && echo ok; [[ $EPOCHSECONDS =~ ^[0-9]{10}$ ]] && echo epoch
