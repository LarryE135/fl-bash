# @category: eval-source
# @exit: 0
# @platform: any
echo 'local L=in 2>/dev/null; G=glob' > s.sh; f(){ . ./s.sh; echo "f:$L"; }; f; echo "out:${L-unset} $G"
