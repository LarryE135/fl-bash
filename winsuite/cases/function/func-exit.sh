# @category: function
# @exit: 0
# @platform: any
f(){ exit 4; }; (f; echo no); echo rc=$?
