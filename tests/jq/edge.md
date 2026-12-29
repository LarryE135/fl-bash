# Built-in jq boundary comparisons

This opt-in differential suite compares the built-in applet with a real jq process. It does not change `run.py` or the historical 181-case baseline. The reference results are version-sensitive; the focused set was checked against jq 1.7 and 1.7.1 on Linux.

```bash
cargo build --release --locked
python3 tests/jq/edge_run.py --flash target/release/flash-sh --jq /usr/bin/jq --focused tests/jq/edge_cases.json --json target/jq-edge-focused.json
```

The runner forces the built-in implementation with `FLASH_SH_JQ=builtin`. It records output bytes, stderr, and exit status; stderr wording alone is not a mismatch. Focused mode exits nonzero on a mismatch. For the larger generated matrix, omit `--focused` and pass an optional `--seed`. Matrix mode reports the count and saves all results without returning failure solely for observed differences.

## Raw lines from files and stdin

Use `--agent-raw` with a native jq reference to check 10 byte sequences, eight filters and two input methods. This includes an unterminated CR, CRLF, doubled CR, embedded NUL and Unicode. The reference gets `-b` on Windows to keep its stdout binary. Files and stdin are passed byte for byte. A mismatch or timeout returns a failing status. This set covers line-oriented `-R` filters and excludes whole-file `-Rs`.

```powershell
python -X utf8 tests/jq/edge_run.py --agent-raw --flash $exe --jq $jq --json target/jq-raw.json
```
