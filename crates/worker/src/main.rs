use anyhow::{Context, Result, bail};
use roamshift_protocol::PROTOCOL_VERSION;
use roamshift_protocol::messages::{HeartbeatRequest, RegisterExecutorRequest};
use sha2::{Digest, Sha256};
use std::env;
use std::process::Command;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let control = env::var("ROAMSHIFT_CONTROL").unwrap_or_else(|_| "http://127.0.0.1:7480".into());
    let token = env::var("ROAMSHIFT_TOKEN").context("ROAMSHIFT_TOKEN is required")?;
    let environment = env::var("ROAMSHIFT_ENVIRONMENT").unwrap_or_else(|_| "desktop".into());
    let start_id = env::var("ROAMSHIFT_START_ID").unwrap_or_else(|_| uuid_like());
    probe_tools()?;

    let client = reqwest::Client::new();
    let register = RegisterExecutorRequest {
        protocol: PROTOCOL_VERSION.into(),
        start_id: roamshift_protocol::ids::OpaqueId::parse(start_id)?,
        capability_versions: vec!["file.measure@1".into()],
        environment: environment.clone(),
        capacity: 1,
        proof_ref: format!("device-proof:{environment}"),
    };
    let response = client
        .post(format!("{control}/v1/executors/register"))
        .bearer_auth(&token)
        .json(&register)
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("register failed: {}", response.text().await?);
    }
    let registered: serde_json::Value = response.json().await?;
    println!(
        "{}",
        serde_json::json!({"event":"registered","body": registered})
    );
    let executor_id = registered["executor_id"].as_str().context("executor_id")?;
    let epoch = registered["session_epoch"]
        .as_u64()
        .context("session_epoch")?;
    let binary = hex::encode(Sha256::digest(std::fs::read(env::current_exe()?)?));
    let capability = hex::encode(Sha256::digest(b"file.measure@1"));

    let mut seq = 1;
    loop {
        let beat = HeartbeatRequest {
            protocol: PROTOCOL_VERSION.into(),
            session_epoch: epoch,
            seq,
            free_slots: 1,
            binary_digest: binary.clone(),
            capability_digest: capability.clone(),
        };
        let response = client
            .post(format!("{control}/v1/executors/{executor_id}/heartbeat"))
            .bearer_auth(&token)
            .json(&beat)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("heartbeat failed: {}", response.text().await?);
        }
        println!("{}", serde_json::json!({"event":"heartbeat","seq": seq}));
        seq += 1;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                let _ = client
                    .post(format!("{control}/v1/executors/{executor_id}/drain"))
                    .bearer_auth(&token)
                    .send()
                    .await;
                println!("{}", serde_json::json!({"event":"draining","executor_id": executor_id}));
                return Ok(());
            }
            _ = tokio::time::sleep(Duration::from_secs(15)) => {}
        }
    }
}

fn probe_tools() -> Result<()> {
    let output = Command::new("wc")
        .arg("-c")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !output.status.success() && output.stderr.is_empty() && output.stdout.is_empty() {
        bail!("wc probe failed");
    }
    Command::new("uname")
        .arg("-s")
        .output()
        .context("uname probe")?;
    Ok(())
}

fn uuid_like() -> String {
    hex::encode(Sha256::digest(
        format!("{:?}-{}", std::time::SystemTime::now(), std::process::id()).as_bytes(),
    ))[..32]
        .to_string()
}
