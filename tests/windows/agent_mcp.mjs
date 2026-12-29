// Exercise an unpacked, standalone fl-bash-mcp through real stdio.
// node tests/windows/agent_mcp.mjs PACKAGE [--exe EXE] [--json REPORT]
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { parseArgs } from "node:util";

const { values, positionals } = parseArgs({
  options: { exe: { type: "string" }, json: { type: "string" } }, allowPositionals: true,
});
assert.equal(positionals.length, 1, "pass the unpacked package directory");
assert.equal(process.platform, "win32", "requires Windows");
const pkg = path.resolve(positionals[0]);
const server = path.join(pkg, "bin/fl-bash-mcp.mjs");
const version = JSON.parse(fs.readFileSync(path.join(pkg, "package.json"), "utf8")).version;
fs.accessSync(server);
if (values.exe) fs.accessSync(values.exe);
const results = [];

async function exercise(cold) {
  const mode = cold ? "no-standby" : "default";
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "fl-agent 临时 [1] & "));
  const workspace = path.join(root, "工作 区");
  const temp = path.join(root, "temp");
  const sub = "任务 [1] & A";
  const file = name => path.join(workspace, name);
  fs.mkdirSync(file(sub), { recursive: true });
  fs.mkdirSync(temp);
  fs.writeFileSync(file("label"), "root");
  fs.writeFileSync(file(sub + "/label"), "sub");
  const node = '"' + process.execPath.replaceAll("\\", "/") + '"';
  fs.writeFileSync(file("worker.mjs"), [
    'import fs from "node:fs";',
    'const [task, ...args] = process.argv.slice(2);',
    'switch (task) {',
    '  case "args": process.stdout.write(JSON.stringify(args)); break;',
    '  case "bytes": process.stdout.write(fs.readFileSync(0)); break;',
    '  case "cwd": process.stdout.write(fs.readFileSync("label")); break;',
    '  case "env": process.stdout.write(process.env.STEP || "unset"); break;',
    '  case "build": process.stderr.write("warning\\n"); process.stdout.write("partial\\n"); process.exitCode = 9; break;',
    '  default: process.exitCode = 2;',
    '}',
  ].join("\n"));
  // No real client config, tokens, user shell init, jq, Git Bash or WSL on PATH.
  const env = {
    SystemRoot: process.env.SystemRoot, WINDIR: process.env.WINDIR,
    PATH: path.join(process.env.SystemRoot, "System32"), COMSPEC: process.env.COMSPEC,
    PATHEXT: ".COM;.EXE;.BAT;.CMD", TEMP: temp, TMP: temp, HOME: workspace, USERPROFILE: workspace,
    FL_BASH_WORKSPACE: workspace, FL_BASH_MAX_OUTPUT_BYTES: "1025", LC_ALL: "C.UTF-8",
    AGENT_TEST_TOKEN: "dummy", AGENT_TEST_LABEL: "kept", FLASH_SH_JQ: "builtin",
  };
  if (cold) env.FL_BASH_NO_STANDBY = "1";
  if (values.exe) env.FL_BASH_BIN = path.resolve(values.exe);
  const child = spawn(process.execPath, [server], { cwd: root, env, stdio: "pipe" });
  const closed = once(child, "close");
  child.stderr.resume();
  const pending = new Map();
  const stray = [];
  let seq = 0;
  const write = msg => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...msg }) + "\n");
  createInterface({ input: child.stdout }).on("line", line => {
    let msg;
    try { msg = JSON.parse(line); } catch { stray.push("invalid JSON"); return; }
    const finish = pending.get(msg.id);
    if (msg.jsonrpc !== "2.0" || !finish) stray.push(msg.id);
    else finish(msg);
  });
  function request(method, params) {
    const id = ++seq;
    const done = new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error("no reply to " + method + " " + id));
      }, 15000);
      pending.set(id, msg => {
        clearTimeout(timer);
        pending.delete(id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      });
    });
    write({ id, method, params });
    return { id, done };
  }
  const rpc = (method, params = {}) => request(method, params).done;
  const start = args => request("tools/call", { name: "fl_bash", arguments: args });
  async function call(command, args = {}) {
    const reply = await start({ command, ...args }).done;
    assert.equal(reply.isError, false, reply.content[0].text.slice(0, 180));
    const r = reply.structuredContent;
    assert.ok(Number.isInteger(r.exitCode));
    assert.equal(typeof r.stderr, "string");
    assert.equal(typeof r.stdout, "string");
    return r;
  }
  async function expect(cmd, stdout, args = {}, exitCode = 0, stderr = "") {
    const r = await call(cmd, args);
    assert.deepEqual([r.exitCode, r.stdout, r.stderr, r.timedOut, r.truncated],
                     [exitCode, stdout, stderr, false, false]);
  }
  async function check(name, fn) {
    const row = { mode, name, status: "PASS" };
    try { await fn(); }
    catch (e) {
      row.status = "FAIL";
      row.detail = String(e.message).slice(0, 380).replaceAll(root, "<tmp>");
      console.error(mode, name, row.detail);
    }
    results.push(row);
  }

  try {
    const init = await rpc("initialize", { protocolVersion: "2025-11-25", capabilities: {},
      clientInfo: { name: "agent-test", version: "1" } });
    assert.equal(init.protocolVersion, "2025-11-25");
    assert.equal(init.serverInfo.version, version);
    write({ method: "notifications/initialized" });
    await check("schema", async () => {
      const { tools } = await rpc("tools/list");
      assert.deepEqual(tools.map(t => t.name), ["fl_bash"]);
      assert.deepEqual(tools[0].inputSchema.required, ["command"]);
      assert.ok(tools[0].outputSchema.required.includes("timedOut"));
    });
    await check("filtered-environment", () =>
      expect('printf "%s|%s|%s" "$AGENT_TEST_LABEL" "$AGENT_TEST_TOKEN" "$FL_BASH_WORKSPACE"', "kept||"));
    await check("relative-workdir", () => expect("cat label", "sub", { workdir: sub }));
    await check("native-workdir", () => expect("cat label", "sub", { workdir: file(sub) }));
    await check("drive-workdir", () => expect("cat label", "sub", {
      workdir: "/" + workspace[0].toLowerCase() + file(sub).slice(2).replaceAll("\\", "/"),
    }));
    await check("fresh-shell", async () => {
      await expect("export STEP=private; cd '" + sub + "' && cat label", "sub");
      await expect('printf "[%s]" "$STEP"; cat label', "[]root");
    });
    await check("empty-stdin", () => expect("if read -r x; then echo unexpected; else echo eof; fi", "eof\n"));
    await check("nul-and-crlf", () => expect("printf '猫\\0A\\r\\nB\\r'", "猫\0A\r\nB\r"));
    await check("json-lines", () => expect("printf '%s\\n' '{\"name\":\"中文\"}' | jq -r .name", "中文\n"));
    await check("pipefail", () => expect("set -o pipefail; { echo out; echo err >&2; exit 7; } | cat",
                                         "out\n", {}, 7, "err\n"));
    await check("exit-124-is-not-timeout", () => expect("exit 124", "", {}, 124));
    await check("native-argv", () => expect(
      node + ' worker.mjs args "" "a b" "汉字" "-x" -- "a&b" \'x"y\'',
      JSON.stringify(["", "a b", "汉字", "-x", "--", "a&b", 'x"y'])));
    await check("native-cwd", () => expect(node + " ../worker.mjs cwd", "sub", { workdir: sub }));
    await check("native-env", () => expect(
      "STEP='build 版本' " + node + " worker.mjs env; " + node + " worker.mjs env", "build 版本unset"));
    await check("native-stream", () => expect(
      "printf 'one\\0猫\\r\\n' | " + node + " worker.mjs bytes | cat", "one\0猫\r\n"));
    await check("native-pipefail", async () => {
      await expect("set -eo pipefail; " + node + " worker.mjs build | tee stage; mv stage final",
                   "partial\n", {}, 9, "warning\n");
      assert.equal(fs.readFileSync(file("stage"), "utf8"), "partial\n");
      assert.ok(!fs.existsSync(file("final")));
    });
    await check("backup-collision", async () => {
      fs.writeFileSync(file("old"), "live");
      fs.writeFileSync(file("old.bak"), "incoming");
      const r = await call("mv -b -S .bak old.bak old");
      assert.equal(r.exitCode, 1);
      assert.ok(r.stderr.length > 0);
      assert.equal(fs.readFileSync(file("old"), "utf8"), "live");
      assert.equal(fs.readFileSync(file("old.bak"), "utf8"), "incoming");
    });
    await check("unicode-backup-source", async () => {
      fs.writeFileSync(file("d"), "old");
      fs.writeFileSync(file("dÉ"), "new");
      const alias = fs.existsSync(file("dé"));
      const r = await call("mv -b -S é dÉ d");
      // A case-sensitive workspace can keep both names, so the move is safe there.
      assert.equal(fs.readFileSync(file("d"), "utf8"), alias ? "old" : "new");
      assert.equal(fs.readFileSync(file(alias ? "dÉ" : "dé"), "utf8"), alias ? "new" : "old");
      assert.equal(r.exitCode, alias ? 1 : 0);
      assert.equal(Boolean(r.stderr), alias);
    });
    await check("backup-of-earlier-output", async () => {
      fs.mkdirSync(file("outdir"));
      fs.writeFileSync(file("config~"), "first");
      fs.writeFileSync(file("config"), "second");
      fs.writeFileSync(file("outdir/config"), "original");
      const r = await call("mv -b config~ config outdir && echo ok > moved");
      assert.equal(r.exitCode, 1);
      assert.ok(r.stderr.length > 0 && !fs.existsSync(file("moved")));
      assert.equal(fs.readFileSync(file("outdir/config~"), "utf8"), "first");
      assert.equal(fs.readFileSync(file("outdir/config"), "utf8"), "original");
      assert.equal(fs.readFileSync(file("config"), "utf8"), "second");
    });
    await check("edit-glob-includes-backup", async () => {
      fs.writeFileSync(file("settings"), "before");
      fs.writeFileSync(file("settings.bak"), "prior");
      const r = await call("sed -i.bak s/before/after/ settings*");
      assert.equal(r.exitCode, 4);
      assert.ok(r.stderr.length > 0 && !fs.existsSync(file("settings.bak.bak")));
      assert.equal(fs.readFileSync(file("settings"), "utf8"), "before");
      assert.equal(fs.readFileSync(file("settings.bak"), "utf8"), "prior");
    });
    await check("incomplete-ready-marker", async () => {
      fs.writeFileSync(file("build.log"), "building\r\nREADY\r");
      const r = await call("grep -xq READY build.log && echo publish > published");
      assert.ok(!fs.existsSync(file("published")), "published an incomplete build");
      assert.equal(r.exitCode, 1);
    });
    await check("jq-raw-file-and-pipe", async () => {
      fs.writeFileSync(file("rows"), "a\r\nb\r");
      await expect("jq -Rc length rows && cat rows | jq -Rc length", "1\n2\n2\n2\n");
    });
    await check("parallel-workdirs", async () => {
      const jobs = Array.from({ length: 8 }, (_, i) => {
        const workdir = "job " + i;
        fs.mkdirSync(file(workdir));
        fs.writeFileSync(file(workdir + "/label"), String(i));
        return expect((i % 2 ? "" : "sleep 0.1; ") + "cat label; echo e" + i + " >&2; exit " + i,
                      String(i), { workdir }, i, "e" + i + "\n");
      });
      const errors = (await Promise.allSettled(jobs)).filter(r => r.status === "rejected");
      assert.equal(errors.length, 0, errors[0]?.reason?.message);
    });
    for (const [name, args, diagnostic] of [
      ["blank", { command: " " }, /non-empty/],
      ["wrong-timeout", { timeoutMs: "10" }, /timeoutMs/],
      ["zero-timeout", { timeoutMs: 0 }, /timeoutMs/],
      ["unknown-argument", { extra: 1 }, /unknown argument/],
      ["missing-directory", { workdir: "missing" }, /not an existing directory/],
      ["file-as-directory", { workdir: "label" }, /not an existing directory/],
      ["ambiguous-directory", { workdir: "/usr/local" }, /ambiguous/],
      ["no-confirmation", { command: "rm -rf disposable" }, /needs confirmation/],
    ]) {
      await check("reject-" + name, async () => {
        fs.mkdirSync(file("disposable"), { recursive: true });
        const r = await start({ command: "echo bad > unexpected", ...args }).done;
        assert.equal(r.isError, true);
        assert.match(r.content[0].text, diagnostic);
        assert.ok(!fs.existsSync(file("unexpected")) && fs.existsSync(file("disposable")));
      });
    }
    await check("inline-limit", async () => {
      const text = "x".repeat(1022) + "猫";
      fs.writeFileSync(file("limit"), text);
      await expect("cat limit", text);
    });
    await check("spill-utf8-two-streams", async () => {
      const out = "A" + "猫".repeat(4000) + "Z";
      const err = "B" + "🌲".repeat(3000) + "Y";
      fs.writeFileSync(file("out"), out);
      fs.writeFileSync(file("err"), err);
      const r = await call("cat out; cat err >&2");
      assert.equal(r.exitCode, 0);
      assert.equal(r.truncated, true);
      assert.notEqual(r.spillPath, r.stderrSpillPath);
      for (const [inline, spill, full] of [[r.stdout, r.spillPath, out], [r.stderr, r.stderrSpillPath, err]]) {
        assert.ok(path.resolve(spill).startsWith(temp + path.sep));
        assert.deepEqual(fs.readFileSync(spill), Buffer.from(full));
        const [head, omitted, tail] = inline.split(/\n…\[(\d+) bytes omitted\]…\n/);
        assert.ok(head && tail && full.startsWith(head) && full.endsWith(tail));
        assert.equal(Buffer.byteLength(head + tail) + Number(omitted), Buffer.byteLength(full));
      }
    });
    await check("timeout-sibling-and-recovery", async () => {
      const [slow] = await Promise.all([
        call("sleep 1; echo late > timeout-late", { timeoutMs: 250 }),
        expect("sleep 0.4; printf alive", "alive"),
      ]);
      assert.equal(slow.timedOut, true);
      assert.equal(slow.exitCode, 124);
      await expect("cat label", "root");
    });
    await check("cancel-in-flight", async () => {
      const task = start({ command: "echo start > started; sleep 1; echo late > cancel-late" });
      try {
        const deadline = Date.now() + 4000;
        while (!fs.existsSync(file("started")) && Date.now() < deadline) await delay(25);
        assert.ok(fs.existsSync(file("started")), "command did not start");
        write({ method: "notifications/cancelled", params: { requestId: task.id } });
        await expect("echo recovered", "recovered\n");
        await delay(1200);
        assert.ok(pending.has(task.id), "reply after cancellation");
        assert.ok(!fs.existsSync(file("cancel-late")) && !fs.existsSync(file("timeout-late")));
      } finally {
        pending.get(task.id)?.({ result: null });
        await task.done;
      }
    });
    await check("clean-stdio", async () => {
      await rpc("ping");
      assert.deepEqual(stray, []);
    });
  } finally {
    child.stdin.end();
    const timer = setTimeout(() => child.kill(), 5000);
    try {
      const [code] = await closed;
      await check("shutdown-and-spill-cleanup", () => {
        assert.equal(code, 0);
        assert.deepEqual(fs.readdirSync(temp).filter(s => s.startsWith("fl-bash-spill-")), []);
      });
    } finally {
      clearTimeout(timer);
      // Windows may briefly retain a directory handle after stdio closes.
      // Verify shutdown and spill cleanup above before retrying fixture removal.
      await fs.promises.rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 80 });
    }
  }
}

await exercise(false);
await exercise(true);
const failed = results.filter(r => r.status === "FAIL").length;
console.log(version, results.length, "checks,", failed, "failed");
if (values.json) fs.writeFileSync(values.json, JSON.stringify({ version, results }, null, 2) + "\n");
process.exitCode = failed ? 1 : 0;
