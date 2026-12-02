//! End-to-end tests: generate captures with `gen`, analyse them with the CLI.

use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_baudhound"))
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("baudhound-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn run(cmd: &mut Command) -> Output {
    let out = cmd.output().expect("binary runs");
    assert!(
        out.status.success(),
        "command failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn scan_json(args: &[&str]) -> serde_json::Value {
    let mut cmd = bin();
    cmd.args(args).arg("--json");
    let out = run(&mut cmd);
    serde_json::from_slice(&out.stdout).expect("valid JSON")
}

fn gen_file(name: &str, extra: &[&str]) -> String {
    let path = tmp(name);
    let p = path.to_str().unwrap().to_string();
    run(bin().args(["gen", "-o", &p]).args(extra));
    p
}

fn tx_channel(v: &serde_json::Value) -> serde_json::Value {
    v["files"][0]["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["role"] == "uart-tx")
        .cloned()
        .expect("a uart-tx channel")
}

#[test]
fn sr_round_trip_with_all_extras() {
    let p = gen_file(
        "all.sr",
        &[
            "--clock",
            "250k",
            "--floating",
            "--rx-text",
            "root\n",
            "--glitches",
            "10",
            "--jitter",
            "0.05",
        ],
    );
    let v = scan_json(&[&p]);
    let roles: Vec<&str> = v["files"][0]["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["uart-rx", "uart-tx", "clock", "unknown"]);
    let tx = tx_channel(&v);
    assert_eq!(tx["uart"]["standard"], 115200);
    assert_eq!(tx["uart"]["framing"], "8N1");
    assert!(
        tx["text"]
            .as_str()
            .unwrap()
            .contains("Hit any key to stop autoboot")
    );
}

#[test]
fn saleae_csv_inverted_7e1() {
    let p = gen_file(
        "saleae.csv",
        &[
            "--format",
            "saleae-csv",
            "--baud",
            "921600",
            "--framing",
            "7E1",
            "--invert",
            "-s",
            "8M",
        ],
    );
    let tx = tx_channel(&scan_json(&[&p]));
    assert_eq!(tx["uart"]["standard"], 921600);
    assert_eq!(tx["uart"]["framing"], "7E1");
    assert_eq!(tx["uart"]["inverted"], true);
}

#[test]
fn sigrok_csv_8o1_low_baud() {
    let p = gen_file(
        "sigrok.csv",
        &[
            "--baud",
            "9600",
            "--framing",
            "8O1",
            "--text",
            "U-Boot 2023.01\r\nlogin: ",
        ],
    );
    let tx = tx_channel(&scan_json(&[&p]));
    assert_eq!(tx["uart"]["standard"], 9600);
    assert_eq!(tx["uart"]["framing"], "8O1");
    let tags: Vec<&str> = tx["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["tag"].as_str().unwrap())
        .collect();
    assert!(tags.contains(&"login-prompt"));
}

#[test]
fn raw_binary_needs_samplerate() {
    let p = gen_file("raw.bin", &["--baud", "1500000", "-s", "24M"]);
    let out = bin().arg(&p).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--samplerate"));
    let tx = tx_channel(&scan_json(&[&p, "--samplerate", "24MHz"]));
    assert_eq!(tx["uart"]["standard"], 1500000);
}

#[test]
fn nonstandard_and_skewed_rates() {
    let p = gen_file("odd.sr", &["--baud", "100000", "-s", "4M"]);
    let tx = tx_channel(&scan_json(&[&p]));
    assert_eq!(tx["uart"]["nonstandard"], true);
    assert!(tx["uart"]["standard"].is_null());

    let p = gen_file("skew.sr", &["--baud", "57600", "--skew", "-0.02"]);
    let tx = tx_channel(&scan_json(&[&p]));
    assert_eq!(tx["uart"]["standard"], 57600);
}

#[test]
fn text_report_and_channel_filter() {
    let p = gen_file("text.sr", &[]);
    let out = run(bin().args([p.as_str(), "--color", "never", "-c", "D1"]));
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("uart-tx"));
    assert!(!s.contains("idle-high"), "D0 should be filtered out:\n{s}");
    assert!(s.contains("[uboot-autoboot]"));
    assert!(s.contains("| ipcam login:"));

    let out = run(bin().args(["scan", p.as_str(), "--no-text", "--color", "never"]));
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(!s.contains("decoded text:"));
}

#[test]
fn forced_baud_and_framing() {
    let p = gen_file("forced.sr", &["--baud", "38400", "--framing", "8E1"]);
    let tx = tx_channel(&scan_json(&[&p, "--baud", "38400", "--framing", "8E1"]));
    assert_eq!(tx["uart"]["framing"], "8E1");
    assert_eq!(tx["uart"]["errors"], 0);
}

#[test]
fn helpful_errors() {
    let out = bin().output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no capture files"));

    let p = gen_file("err.sr", &[]);
    let out = bin().args([p.as_str(), "-c", "nope"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no channel `nope`"));

    let out = bin()
        .args(["gen", "-o", tmp("x.sr").to_str().unwrap(), "--clock", "1M"])
        .output()
        .unwrap();
    assert!(!out.status.success());

    let out = bin().arg(tmp("does-not-exist.sr")).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot open"));
}
