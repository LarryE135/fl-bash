# @category: function
# @exit: 0
# @platform: any
outer(){ inner(){ echo inner; }; }; outer; inner
