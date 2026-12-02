# @category: eval-source
# @exit: 0
# @platform: any
echo 'SV=sourced; sf(){ echo from-func; }' > lib.sh; source ./lib.sh; echo $SV; sf; . ./lib.sh; echo again
