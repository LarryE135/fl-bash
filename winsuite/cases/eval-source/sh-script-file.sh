# @category: eval-source
# @exit: 6
# @platform: any
printf '#!/bin/bash\necho script-ran "$@"\nexit 6\n' > s.sh; chmod +x s.sh; ./s.sh a; echo rc=$?; "$BASH" s.sh b
