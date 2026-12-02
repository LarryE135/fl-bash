# @category: function
# @exit: 0
# @platform: any
greet(){ echo "hi $1"; }; greet there; function other { echo other $#; }; other a b
