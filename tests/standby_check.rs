//! One-shot standby protocol over real pipes, including the pre-dispatch handshake.
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const STANDBY: &[&str] = &["--standby"];

fn field(frame: &mut Vec<u8>, bytes: &[u8]) {
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(bytes);
}

fn check_frame(mode: u8, script: &[u8]) -> Vec<u8> {
    let mut frame = b"FSC1".to_vec();
    frame.push(mode);
    field(&mut frame, script);
    frame
}

struct Work(PathBuf);

impl Work {
    fn new(case: &str) -> Self {
        let name = format!("flash-standby-{case}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("hook.sh"), "echo ran > hook-ran\n").unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str], input: Vec<u8>) -> (i32, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .args(args)
            .current_dir(&self.0)
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_EXTRA_FDS")
            .env("BASH_ENV", "hook.sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let standby = args == STANDBY;
        let exchange = thread::spawn(move || {
            if standby {
                let mut ready = [0; 4];
                stdout.read_exact(&mut ready).unwrap();
                assert_eq!(&ready, b"FSHR");
            }
            // Drain the response concurrently. Dropping the writer sends EOF.
            let writer = thread::spawn(move || stdin.write_all(&input));
            let body = io::read_to_string(stdout).unwrap();
            (writer.join().unwrap(), body)
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !exchange.is_finished() || child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("timed out during {args:?} exchange");
            }
            thread::sleep(Duration::from_millis(2));
        }
        let code = child.wait().unwrap().code().unwrap();
        let (write, body) = exchange.join().unwrap();
        // A worker can reject an oversized request before reading its body.
        if let Err(err) = write {
            assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
            assert!(standby && code == 2 && body.is_empty(), "{args:?}: {err}");
        }
        (code, body)
    }

    fn matches_cli(&self, mode: u8, script: &str, expected: i32) {
        let args: &[&str] = match mode {
            0 => &["--check=read-only", "--json"],
            1 => &["--inspect"],
            _ => unreachable!(),
        };
        let cli = self.run(args, script.as_bytes().to_vec());
        assert_eq!(cli.0, expected, "{args:?}: {cli:?}");
        assert!(cli.1.starts_with('{') && cli.1.ends_with("}\n"), "{cli:?}");
        let actual = self.run(STANDBY, check_frame(mode, script.as_bytes()));
        assert_eq!(actual, cli, "{args:?}, {} script bytes", script.len());
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn checks_match_cli_without_running_scripts_or_bash_env() {
    let work = Work::new("parity");
    for (script, read_only, inspect) in [
        // Keep a literal scalar in the shell's raw-byte range visible in the JSON.
        ("\u{feff}cat < '文档\u{10ff80}' && wc -l file", 0, 0),
        ("echo $(echo ran > expanded)", 1, 0),
        ("echo ran > written", 1, 0),
        ("if true; then echo hi", 2, 2),
        ("", 1, 0),
    ] {
        work.matches_cli(0, script, read_only);
        work.matches_cli(1, script, inspect);
    }
    for marker in ["hook-ran", "expanded", "written"] {
        assert!(!work.0.join(marker).exists(), "unexpected write: {marker}");
    }
}

#[test]
fn script_limit_is_inclusive_and_counts_utf8_bytes() {
    let work = Work::new("limit");
    let tail = "\necho 你好";
    let mut script = "#".repeat(1024 * 1024 - tail.len());
    script.push_str(tail);
    work.matches_cli(0, &script, 0);
    script.push(' ');
    let oversized = check_frame(0, script.as_bytes());
    assert_eq!(work.run(STANDBY, oversized), (2, String::new()));
}

#[test]
fn malformed_frames_return_no_verdict() {
    let work = Work::new("invalid");
    let mut trailing = check_frame(0, b"echo ok");
    trailing.extend_from_slice(b"; echo ran > written");
    let mut truncated = check_frame(1, b"echo ok");
    truncated.pop();
    for (case, frame) in [
        ("partial magic", b"FSC".to_vec()),
        ("missing mode", b"FSC1".to_vec()),
        ("unknown mode", check_frame(2, b"echo ok")),
        ("short length", b"FSC1\0\x01\0\0".to_vec()),
        ("short script", truncated),
        ("NUL", check_frame(0, b"echo ok\0echo bad")),
        ("invalid UTF-8", check_frame(1, b"echo \xff")),
        ("trailing data", trailing),
    ] {
        assert_eq!(work.run(STANDBY, frame), (2, String::new()), "{case}");
    }
    assert!(!work.0.join("written").exists());
    assert!(!work.0.join("hook-ran").exists());
}

#[test]
fn idle_eof_and_fsh1_execution_still_work() {
    let work = Work::new("legacy");
    assert_eq!(work.run(STANDBY, vec![]), (0, String::new()));
    assert!(!work.0.join("hook-ran").exists());

    let mut frame = b"FSH1".to_vec();
    frame.extend_from_slice(&0u64.to_le_bytes()); // no timeout
    field(&mut frame, b""); // keep cwd
    field(&mut frame, b"printf legacy");
    frame.extend_from_slice(&1u32.to_le_bytes());
    field(&mut frame, b"BASH_ENV");
    field(&mut frame, b"hook.sh");
    assert_eq!(work.run(STANDBY, frame), (0, "legacy".into()));
    assert!(work.0.join("hook-ran").is_file());
}
