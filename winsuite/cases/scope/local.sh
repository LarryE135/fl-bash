# @category: scope
# @exit: 0
# @platform: any
x=g; f(){ local x=l; echo $x; g; }; g(){ echo g-sees $x; }; f; echo $x
