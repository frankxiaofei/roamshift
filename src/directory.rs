//! Only the trusted local adapter supplies health evidence. This is not a public API.
use crate::router::{Decision, Query, Reason};
use anyhow::Result;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

const CHECK_TTL_MS: u128 = 60_000;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ready,
    AuthDenied,
    ModelUnavailable,
    Offline,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    checked_at_ms: u128,
    status: Status,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    query: Query,
    checks: HashMap<String, Check>,
}

impl Request {
    pub fn decide(&self) -> Result<Decision> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        self.query.decide_with(|id| self.check(id, now))
    }

    fn check(&self, id: &str, now: u128) -> Reason {
        let Some(check) = self.checks.get(id) else {
            return Reason::Unverified;
        };
        if check.checked_at_ms > now || now - check.checked_at_ms >= CHECK_TTL_MS {
            return Reason::StaleCheck;
        }
        match check.status {
            Status::Ready => Reason::Eligible,
            Status::AuthDenied => Reason::AuthDenied,
            Status::ModelUnavailable => Reason::ModelUnavailable,
            Status::Offline => Reason::Offline,
        }
    }
}
