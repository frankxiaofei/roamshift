use anyhow::{Context, Result, bail};
use roamshift_protocol::PROTOCOL_VERSION;
use roamshift_protocol::messages::{HeartbeatRequest, RegisterExecutorRequest};
use sha2::{Digest, Sha256};
use std::env;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Notify;

#[tokio::main]
async fn main() -> Result<()> {
    let control = env::var("ROAMSHIFT_CONTROL").unwrap_or_else(|_| "http://127.0.0.1:7480".into());
    let token = env::var("ROAMSHIFT_TOKEN").context("ROAMSHIFT_TOKEN is required")?;
    let environment = env::var("ROAMSHIFT_ENVIRONMENT").unwrap_or_else(|_| "desktop".into());
    let start_id = env::var("ROAMSHIFT_START_ID").unwrap_or_else(|_| uuid_like());
    let capability_versions = env::var("ROAMSHIFT_CAPABILITIES")
        .unwrap_or_else(|_| "file.measure@1".into())
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    if capability_versions
        .iter()
        .any(|item| item.starts_with("file.measure"))
    {
        probe_tools()?;
    }

    let client = reqwest::Client::new();
    if capability_versions
        .iter()
        .any(|item| item == "agent.hermes@1")
    {
        probe_hermes(&client).await?;
    }
    let register = RegisterExecutorRequest {
        protocol: PROTOCOL_VERSION.into(),
        start_id: roamshift_protocol::ids::OpaqueId::parse(start_id)?,
        capability_versions: capability_versions.clone(),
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
    let capability = hex::encode(Sha256::digest(capability_versions.join(",").as_bytes()));

    let seq = Arc::new(AtomicU64::new(1));
    loop {
        let beat = BeatCtx {
            client: &client,
            control: &control,
            token: &token,
            executor_id,
            epoch,
            seq: &seq,
            binary: &binary,
            capability: &capability,
        };
        if let Err(error) = heartbeat(&beat).await {
            println!(
                "{}",
                serde_json::json!({"event":"heartbeat_retry","error": error.to_string()})
            );
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        if let Some(assignment) = claim(&client, &control, &token, executor_id, epoch).await? {
            if let Err(error) = ack(&client, &control, &token, &assignment).await {
                println!(
                    "{}",
                    serde_json::json!({"event":"ack_failed","error": error.to_string()})
                );
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let wake = Arc::new(Notify::new());
            let keepalive = tokio::spawn(keep_lease(
                client.clone(),
                control.clone(),
                token.clone(),
                executor_id.to_string(),
                epoch,
                seq.clone(),
                binary.clone(),
                capability.clone(),
                assignment.clone(),
                stop.clone(),
                wake.clone(),
            ));
            match execute_assignment(&client, &assignment).await {
                Ok(result) => {
                    stop.store(true, Ordering::SeqCst);
                    wake.notify_waiters();
                    let _ = keepalive.await;
                    complete(&client, &control, &token, &assignment, &result).await?;
                    println!(
                        "{}",
                        serde_json::json!({"event":"completed","result": result})
                    );
                }
                Err(error) => {
                    // 单次执行失败不能让执行器退出，否则后续任务会一直停在 leased。
                    stop.store(true, Ordering::SeqCst);
                    wake.notify_waiters();
                    let _ = keepalive.await;
                    if let Err(fail_error) = fail(&client, &control, &token, &assignment).await {
                        println!(
                            "{}",
                            serde_json::json!({"event":"fail_report_failed","error": fail_error.to_string()})
                        );
                    }
                    println!(
                        "{}",
                        serde_json::json!({"event":"execute_failed","error": error.to_string()})
                    );
                }
            }
        }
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
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

struct BeatCtx<'a> {
    client: &'a reqwest::Client,
    control: &'a str,
    token: &'a str,
    executor_id: &'a str,
    epoch: u64,
    seq: &'a AtomicU64,
    binary: &'a str,
    capability: &'a str,
}

async fn heartbeat(ctx: &BeatCtx<'_>) -> Result<()> {
    let current = ctx.seq.fetch_add(1, Ordering::SeqCst);
    let beat = HeartbeatRequest {
        protocol: PROTOCOL_VERSION.into(),
        session_epoch: ctx.epoch,
        seq: current,
        free_slots: 1,
        binary_digest: ctx.binary.to_string(),
        capability_digest: ctx.capability.to_string(),
    };
    let response = ctx
        .client
        .post(format!(
            "{}/v1/executors/{}/heartbeat",
            ctx.control, ctx.executor_id
        ))
        .bearer_auth(ctx.token)
        .json(&beat)
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("heartbeat failed: {}", response.text().await?);
    }
    println!(
        "{}",
        serde_json::json!({"event":"heartbeat","seq": current})
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn keep_lease(
    client: reqwest::Client,
    control: String,
    token: String,
    executor_id: String,
    epoch: u64,
    seq: Arc<AtomicU64>,
    binary: String,
    capability: String,
    assignment: serde_json::Value,
    stop: Arc<AtomicBool>,
    wake: Arc<Notify>,
) {
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if stop.load(Ordering::SeqCst) {
            break;
        }
        tokio::select! {
            _ = &mut notified => break,
            _ = tokio::time::sleep(Duration::from_secs(15)) => {}
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let beat = BeatCtx {
            client: &client,
            control: &control,
            token: &token,
            executor_id: &executor_id,
            epoch,
            seq: &seq,
            binary: &binary,
            capability: &capability,
        };
        if let Err(error) = heartbeat(&beat).await {
            println!(
                "{}",
                serde_json::json!({"event":"heartbeat_retry","error": error.to_string()})
            );
        }
        if let Err(error) = renew(&client, &control, &token, &assignment).await {
            println!(
                "{}",
                serde_json::json!({"event":"renew_failed","error": error.to_string()})
            );
        }
    }
}

async fn claim(
    client: &reqwest::Client,
    control: &str,
    token: &str,
    executor_id: &str,
    epoch: u64,
) -> Result<Option<serde_json::Value>> {
    let response = client
        .post(format!("{control}/v1/assignments/claim"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "executor_id": executor_id,
            "session_epoch": epoch,
        }))
        .send()
        .await?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    if !response.status().is_success() {
        bail!("claim failed: {}", response.text().await?);
    }
    Ok(Some(response.json().await?))
}

async fn execute_assignment(
    client: &reqwest::Client,
    assignment: &serde_json::Value,
) -> Result<serde_json::Value> {
    match assignment["capability_version"].as_str() {
        Some("agent.hermes@1") => execute_hermes(client, assignment).await,
        _ => execute_measure(assignment),
    }
}

async fn probe_hermes(client: &reqwest::Client) -> Result<()> {
    let wrapper =
        env::var("ROAMSHIFT_HERMES_WRAPPER").unwrap_or_else(|_| "http://127.0.0.1:10086".into());
    let response = client
        .get(format!("{wrapper}/api/v1/health"))
        .send()
        .await
        .context("hermes wrapper health probe")?;
    if !response.status().is_success() {
        bail!("hermes wrapper health failed: {}", response.text().await?);
    }
    Ok(())
}

async fn execute_hermes(
    client: &reqwest::Client,
    assignment: &serde_json::Value,
) -> Result<serde_json::Value> {
    let wrapper =
        env::var("ROAMSHIFT_HERMES_WRAPPER").unwrap_or_else(|_| "http://127.0.0.1:10086".into());
    let prompt = assignment["payload"]["prompt"]
        .as_str()
        .or_else(|| assignment["payload"]["input"]["text"].as_str())
        .context("hermes prompt missing")?;
    let session_id = assignment["attempt_id"].as_str().context("attempt_id")?;
    let submit = client
        .post(format!("{wrapper}/api/v1/runs"))
        .header("X-Trace-Id", session_id)
        .json(&serde_json::json!({
            "session_id": session_id,
            "agent_type": "general",
            "input": {"kind": "text", "text": prompt},
            "instructions": "Answer with a short factual result. Use no tools.",
            "context": {"skills": [], "uploads": [], "upload_relations": []}
        }))
        .send()
        .await?;
    if submit.status() != reqwest::StatusCode::ACCEPTED && !submit.status().is_success() {
        bail!("hermes submit failed: {}", submit.text().await?);
    }
    let body: serde_json::Value = submit.json().await?;
    let run_id = body["runtime_run_id"].as_str().context("runtime_run_id")?;
    let mut events = client
        .get(format!("{wrapper}/api/v1/runs/{run_id}/events"))
        .header("Accept", "text/event-stream")
        .send()
        .await?;
    if !events.status().is_success() {
        bail!("hermes events failed: {}", events.text().await?);
    }
    let mut buffer = String::new();
    let mut answer = String::new();
    let mut completed = false;
    while let Some(chunk) = events.chunk().await? {
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(index) = buffer.find("\n\n") {
            let block = buffer[..index].to_string();
            buffer = buffer[index + 2..].to_string();
            let mut event_type = String::new();
            let mut data_line = String::new();
            for line in block.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    event_type = value.trim().to_string();
                } else if let Some(value) = line.strip_prefix("data:") {
                    data_line = value.trim().to_string();
                }
            }
            if data_line.is_empty() {
                continue;
            }
            let envelope: serde_json::Value =
                serde_json::from_str(&data_line).unwrap_or(serde_json::json!({}));
            if event_type.is_empty() {
                event_type = envelope["event_type"]
                    .as_str()
                    .or_else(|| envelope["type"].as_str())
                    .unwrap_or("")
                    .to_string();
            }
            let payload = if envelope.get("payload").is_some() {
                envelope["payload"].clone()
            } else {
                envelope.clone()
            };
            if event_type == "message.delta"
                && let Some(delta) = payload["delta"]
                    .as_str()
                    .or_else(|| payload["text"].as_str())
            {
                answer.push_str(delta);
            }
            if event_type == "run.completed" {
                completed = true;
                if answer.is_empty()
                    && let Some(text) = payload["final_output"]
                        .as_str()
                        .or_else(|| payload["output"]["text"].as_str())
                        .or_else(|| envelope["final_output"].as_str())
                {
                    answer.push_str(text);
                }
            }
            if event_type == "run.failed" {
                bail!("hermes run failed: {envelope}");
            }
        }
        if completed {
            break;
        }
    }
    if !completed {
        bail!("hermes run did not complete");
    }
    let digest = hex::encode(Sha256::digest(answer.as_bytes()));
    Ok(serde_json::json!({
        "lines": 1,
        "bytes": answer.len() as i64,
        "artifact_digest": digest,
        "answer": answer,
        "runtime_run_id": run_id,
    }))
}

fn execute_measure(assignment: &serde_json::Value) -> Result<serde_json::Value> {
    let path = env::var("ROAMSHIFT_INPUT").context("ROAMSHIFT_INPUT is required to execute")?;
    let bytes = std::fs::read(&path)?;
    let digest = hex::encode(Sha256::digest(&bytes));
    let expected = assignment["input_digest"]
        .as_str()
        .context("input_digest")?;
    if digest != expected {
        bail!("local input digest does not match assignment");
    }
    let output = Command::new("wc").arg("-lc").arg(&path).output()?;
    if !output.status.success() {
        bail!("wc failed");
    }
    let text = String::from_utf8(output.stdout)?;
    let mut parts = text.split_whitespace();
    let lines: i64 = parts.next().context("lines")?.parse()?;
    let size: i64 = parts.next().context("bytes")?.parse()?;
    Ok(serde_json::json!({
        "lines": lines,
        "bytes": size,
        "artifact_digest": digest,
    }))
}

async fn ack(
    client: &reqwest::Client,
    control: &str,
    token: &str,
    assignment: &serde_json::Value,
) -> Result<()> {
    lease_write(client, control, token, assignment, "ack").await
}

async fn renew(
    client: &reqwest::Client,
    control: &str,
    token: &str,
    assignment: &serde_json::Value,
) -> Result<()> {
    lease_write(client, control, token, assignment, "renew").await
}

async fn fail(
    client: &reqwest::Client,
    control: &str,
    token: &str,
    assignment: &serde_json::Value,
) -> Result<()> {
    lease_write(client, control, token, assignment, "fail").await
}

async fn lease_write(
    client: &reqwest::Client,
    control: &str,
    token: &str,
    assignment: &serde_json::Value,
    action: &str,
) -> Result<()> {
    let attempt_id = assignment["attempt_id"].as_str().context("attempt_id")?;
    let response = client
        .post(format!("{control}/v1/attempts/{attempt_id}/{action}"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "session_epoch": assignment["session_epoch"],
            "lease_epoch": assignment["lease_epoch"],
        }))
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("{action} failed: {}", response.text().await?);
    }
    println!(
        "{}",
        serde_json::json!({"event": action, "attempt_id": attempt_id})
    );
    Ok(())
}

async fn complete(
    client: &reqwest::Client,
    control: &str,
    token: &str,
    assignment: &serde_json::Value,
    result: &serde_json::Value,
) -> Result<()> {
    let attempt_id = assignment["attempt_id"].as_str().context("attempt_id")?;
    let response = client
        .post(format!("{control}/v1/attempts/{attempt_id}/complete"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "session_epoch": assignment["session_epoch"],
            "lease_epoch": assignment["lease_epoch"],
            "artifact_digest": result["artifact_digest"],
            "lines": result["lines"],
            "bytes": result["bytes"],
        }))
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("complete failed: {}", response.text().await?);
    }
    Ok(())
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
