# @category: xargs
# @exit: 0
# @platform: any
touch x1 x2 x3; ls x* | xargs rm; ls x* 2>/dev/null | wc -l
