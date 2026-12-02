# @category: scope
# @exit: 0
# @platform: any
f(){ local v=outer; g; echo $v; }; g(){ v=changed; }; f; echo "[${v-unset}]"
