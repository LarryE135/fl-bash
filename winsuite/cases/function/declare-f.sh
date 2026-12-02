# @category: function
# @exit: 0
# @platform: any
f(){ echo x; }; declare -F f; declare -F | grep -c 'declare -f f$' 
