# @category: trap-errexit
# @exit: 0
# @platform: any
f(){ trap 'echo ret-trap' RETURN; echo in-f; }; f; trap - RETURN; echo out
