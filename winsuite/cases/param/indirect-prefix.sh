# @category: param
# @exit: 0
# @platform: any
foo_a=1; foo_b=2; bar=3; echo ${!foo_*}; for v in "${!foo_@}"; do echo $v=${!v}; done
