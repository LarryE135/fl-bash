# @category: function
# @exit: 0
# @platform: any
f(){ return 3; }; f; echo $?; g(){ false; }; g; echo $?; h(){ true; return; }; h; echo $?
