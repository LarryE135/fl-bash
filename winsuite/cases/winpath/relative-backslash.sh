# @category: winpath
# @exit: 0
# @platform: windows
mkdir -p a/b; touch a/b/f; [ -f 'a\b\f' ] && echo bs-ok
