# @category: eval-source
# @exit: 0
# @platform: any
decl="declare -A m=([a]=1 [b]=2)"; eval "$decl"; echo ${m[b]}
