# @category: scope
# @exit: 0
# @platform: any
echo $(( $(echo $BASHPID) != $$ ))
