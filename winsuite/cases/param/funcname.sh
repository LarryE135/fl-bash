# @category: param
# @exit: 0
# @platform: any
f(){ echo $FUNCNAME ${FUNCNAME[1]-main}; g; }; g(){ echo ${FUNCNAME[@]}; }; f
