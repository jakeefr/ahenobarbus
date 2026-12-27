#![cfg(windows)]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_aheno");

#[test]
fn heavy_jobs_take_turns() {
    let dir = std::env::temp_dir().join(format!("aheno queue {}", std::process::id()));
    let run = || {
        let mut c = Command::new(BIN);
        c.env("AHENO_HOME", &dir).env_remove("AHENO_JOB").args(["run", "--max-wait", "0"]);
        c
    };

    // The first job reads until we close its input.
    let mut first = run()
        .args(["cmd.exe", "/d", "/c", "echo ready & sort >nul"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(first.stdout.take().unwrap()).read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "ready");

    let other = run().args(["--slots", "2", "--", "cmd.exe", "/d", "/c", "echo %AHENO_JOB%"]).output().unwrap();
    assert!(other.status.success());
    assert_eq!(String::from_utf8_lossy(&other.stdout).trim(), "1");

    let mut next = run().args(["--max-wait", "0", "cmd.exe", "/d", "/c", "exit 23"]).stderr(Stdio::piped()).spawn().unwrap();
    let mut notice = String::new();
    BufReader::new(next.stderr.take().unwrap()).read_line(&mut notice).unwrap();
    assert!(notice.starts_with("aheno: waiting"), "{notice}");
    assert!(next.try_wait().unwrap().is_none());
    assert!(first.wait().unwrap().success());
    assert_eq!(next.wait().unwrap().code(), Some(23));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reports_bad_options_and_missing_programs() {
    let status = |args: &[&str]| Command::new(BIN).env("AHENO_JOB", "1").args(args).output().unwrap().status.code();
    assert_eq!(status(&["setup"]), Some(2));
    assert_eq!(status(&["run", "--slots", "many"]), Some(2));
    assert_eq!(status(&["run", "no-such-aheno-program.exe"]), Some(127));
}

#[test]
fn guard_preserves_exit_status_and_leaves_the_agent_free_to_queue_jobs() {
    let out = Command::new(BIN)
        .env_remove("AHENO_JOB")
        .args(["guard", "cmd.exe", "/d", "/c", "if defined AHENO_JOB (exit 1) else (exit 37)"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(37), "{:?}", out.stderr);
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
}

#[test]
fn setup_and_removal_keep_other_hooks() {
    use serde_json::{json, Value};
    let dir = std::env::temp_dir().join(format!("aheno settings {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (agent, file) in [("codex", "hooks.json"), ("claude", "settings.json")] {
        let path = dir.join(file);
        let configure = |verb: &str| {
            Command::new(BIN)
                .args([verb, agent])
                .env("USERPROFILE", &dir)
                .env("CODEX_HOME", &dir)
                .env("CLAUDE_CONFIG_DIR", &dir)
                .output()
                .unwrap()
        };
        let old = json!({"other":true, "hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo aheno hook"}]}]}});
        fs::write(&path, old.to_string()).unwrap();
        for _ in 0..2 {
            assert!(configure("setup").status.success());
        }
        let doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let groups = doc["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        let added = &groups[1]["hooks"][0];
        let command = added["command"].as_str().unwrap();
        let program = if agent == "claude" {
            assert_eq!(added["args"], json!(["hook"]));
            command
        } else {
            command.strip_prefix('"').unwrap().strip_suffix("\" hook").unwrap()
        };
        assert_eq!(fs::canonicalize(program).unwrap(), fs::canonicalize(BIN).unwrap());
        assert!(configure("uninstall").status.success());
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(), old);
        for bad in ["{", r#"{"hooks":{"PreToolUse":false}}"#] {
            fs::write(&path, bad).unwrap();
            assert!(!configure("setup").status.success());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hook_waits_for_a_manual_job_without_granting_permission() {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt, thread, time::Duration};
    let dir = std::env::temp_dir().join(format!("aheno hook {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let slot = OpenOptions::new().write(true).create_new(true).share_mode(0).open(dir.join("slot-0.lock")).unwrap();
    let hook = |data: &[u8]| {
        let mut child = Command::new(BIN)
            .arg("hook")
            .env("AHENO_HOME", &dir)
            .env_remove("AHENO_JOB")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(data).unwrap();
        child
    };
    let mut heavy = hook(br#"{"tool_name":"PowerShell","tool_input":{"command":"dotnet build"}}"#);
    let light = hook(br#"{"tool_name":"Bash","tool_input":{"command":"git status"}}"#).wait_with_output().unwrap();
    assert!(light.status.success() && light.stdout.is_empty());
    thread::sleep(Duration::from_millis(800));
    assert!(heavy.try_wait().unwrap().is_none());
    drop(slot);
    let out = heavy.wait_with_output().unwrap();
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    fs::remove_dir_all(dir).unwrap();
}
