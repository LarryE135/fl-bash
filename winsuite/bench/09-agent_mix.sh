# @category: agent 混合片段
mkdir -p d && for i in $(seq 1 30); do echo "x $i" > d/f$i.txt; done; grep -l 1 d/*.txt | wc -l; ls d | head -3; cat d/f1.txt | sed s/x/y/; find d -name "*.txt" | sort | tail -1; rm -rf d
