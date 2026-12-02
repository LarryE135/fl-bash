# @category: scope
# @exit: 0
# @platform: any
f(){ echo f; }; f=var; unset -f f; echo $f; type f 2>/dev/null || echo no-func
