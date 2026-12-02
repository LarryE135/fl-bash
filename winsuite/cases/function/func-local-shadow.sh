# @category: function
# @exit: 0
# @platform: any
x=1; f(){ local x; x=2; g; }; g(){ echo $x; }; f; echo $x
