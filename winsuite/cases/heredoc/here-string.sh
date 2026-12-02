# @category: heredoc
# @exit: 0
# @platform: any
cat <<< "hs $((2*3))"; tr a-z A-Z <<< hello; wc -c <<< ""
