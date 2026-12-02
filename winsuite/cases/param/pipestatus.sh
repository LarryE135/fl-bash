# @category: param
# @exit: 0
# @platform: any
true | false | (exit 3); echo ${PIPESTATUS[@]}; false | true; echo ${PIPESTATUS[0]} ${PIPESTATUS[1]}
