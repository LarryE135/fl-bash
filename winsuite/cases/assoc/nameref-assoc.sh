# @category: assoc
# @exit: 0
# @platform: any
declare -A cfg; set_kv(){ local -n t=$1; t[$2]=$3; }; set_kv cfg host local; echo ${cfg[host]}
