# Pre-warmed static checks

Launch `flash-sh --standby` with binary pipes before a check is needed. Read exactly
four bytes from stdout and verify `FSHR`. Send **one** request and close stdin. Drain
stdout and stderr while waiting for the worker to exit. Pre-warm another process
for the next request. Closing stdin without sending any bytes retires an idle
worker with exit code 0 and no report.

## FSC1 request

| Byte offset | Size | Value |
| --- | --- | --- |
| 0 | 4 | ASCII `FSC1` |
| 4 | 1 | `0` for `--check=read-only --json` or `1` for `--inspect` |
| 5 | 4 | Unsigned little-endian script length in bytes, 0 to 1,048,576 inclusive |
| 9 | Declared length | UTF-8 script without NUL bytes |

The worker waits for EOF after the script so a truncated length cannot authorize
a prefix. Do not append a delimiter or a second request. A leading UTF-8 BOM is
handled as in the CLI. No working directory, environment or timeout fields are
sent. The worker skips shell initialization, `BASH_ENV`, expansions and execution.
Apply a deadline in the host covering the handshake, request and response.

### Node.js frame encoder

```js
function checkFrame(script, mode = 0) {
  if (mode !== 0 && mode !== 1) throw new RangeError("unknown check mode");
  if (typeof script !== "string" || !script.isWellFormed() || script.includes("\0"))
    throw new TypeError("expected a Unicode script without NUL");
  const size = Buffer.byteLength(script, "utf8");
  if (size > 1024 * 1024) throw new RangeError("script exceeds 1 MiB");
  const frame = Buffer.alloc(9 + size);
  frame.write("FSC1", 0, "ascii");
  frame[4] = mode;
  frame.writeUInt32LE(size, 5);
  frame.write(script, 9, "utf8");
  return frame;
}
```

After the handshake, call `worker.stdin.end(checkFrame(script))`. Have the host
handle pipe errors even if the worker exits before consuming the entire request.

## Response

After `FSHR`, a complete check produces one LF-terminated UTF-8 JSON object
identical to the corresponding CLI report. The process exit code carries the
status. An empty script is a valid request with a denied verdict.

| Result | Mode 0 exit | Mode 1 exit | JSON verdict | `safe` |
| --- | --- | --- | --- | --- |
| Read-only | 0 | 0 | `read-only` | `true` |
| Denied | 1 | 0 | `denied` | `false` |
| Syntax error | 2 | 2 | `syntax-error` | `false` |
| Malformed request | 2 | 2 | No report | — |

Only consider a read-only exemption for a successful mode 0 request with a
complete report, `mode: "read-only"`, `verdict: "read-only"` and `safe: true`.
Mode 1 returns 0 for **any** syntactically valid script. Missing, malformed or
inconsistent results, timeouts and I/O errors must fail closed. The host retains
responsibility for workspace policy and [OS confinement](../SECURITY.md).

## Compatibility

`FSHR` signals readiness only. To detect support, send mode 0 with `echo ok` on a
fresh worker. The complete probe is `46 53 43 31 00 07 00 00 00 65 63 68 6f 20 6f 6b`
in hex. Require the read-only result above. Cache support only for that binary.
v1.2.4 rejects this frame with exit 2 and no report. For an older engine with
known static CLI support, send the same script bytes over stdin to a separate
`flash-sh --check=read-only --json -s` or `flash-sh --inspect -s` process.
Never resend a check as an execution request.

The existing [FSH1 execution frame](../src/main.rs) and its `FSHR` handshake
are unchanged. It still carries a timeout, working directory, command and
environment. Execution redirects command stdin to the null device.

Run `cargo test --locked --test standby_check` for protocol coverage. To measure
dispatch through process exit after readiness and compare ordinary execution
against a previous build, run the [benchmark](../bench/standby_check.py) with
`python bench/standby_check.py NEW_EXE --baseline OLD_EXE --runs 50`.
