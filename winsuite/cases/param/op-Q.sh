# @category: param
# @exit: 0
# @platform: any
s="it's a \"test\""; echo ${s@Q}; t=plain; echo ${t@Q}; e=; echo ${e@Q}
