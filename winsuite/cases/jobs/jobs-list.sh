# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
sleep 5 & jobs | sed 's/ \+/ /g'; kill %1; wait 2>/dev/null; jobs; echo end
