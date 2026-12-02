# @category: scope
# @exit: 0
# @platform: any
x=1; x=2 true; echo $x; f(){ echo f-sees $y; }; y=tmp f; echo "[${y-}]"
