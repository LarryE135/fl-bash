# @category: function
# @exit: 0
# @platform: any
f(){ local a=${1:-def} b=${2:-x}; echo $a $b; }; f; f 1; f 1 2
