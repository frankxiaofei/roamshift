//! Keep the public CLI contract: JSON on stdout, nonzero exit on malformed input.
use std::io::Write;
use std::process::{Command, Stdio};

fn roamshift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_roamshift"))
}

fn run(mode: &str, input: &str) -> std::process::Output {
    let mut child = roamshift()
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn roamshift");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write request");
    child.wait_with_output().expect("wait")
}

const QUERY: &str = r#"{
  "account": "501",
  "requires": ["wc"],
  "permitted": ["desktop", "container"],
  "candidates": [
    {"id":"desktop","account":"501","online":true,"tools":["wc","local"],"transfer_bytes":0,"estimated_ms":10},
    {"id":"container","account":"501","online":true,"tools":["wc","isolated"],"transfer_bytes":2870,"estimated_ms":40}
  ]
}"#;

#[test]
fn decide_keeps_json_selection() {
    let output = run("decide", QUERY);
    assert!(output.status.success(), "{:?}", output);
    let decision: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(decision["selected"], "desktop");
}

#[test]
fn malformed_request_fails_the_command() {
    let output = run("decide", "{");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn help_lists_both_decision_entries() {
    let output = roamshift().arg("--help").output().expect("help");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("decide"));
    assert!(text.contains("decide-live"));
}
