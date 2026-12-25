use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub account: String,
    pub requires: Vec<String>,
    pub permitted: Vec<String>,
    pub bound: Option<String>,
    pub prefer: Option<String>,
    pub remaining_ms: Option<u64>,
    pub candidates: Vec<Candidate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: String,
    pub account: String,
    pub online: bool,
    pub tools: Vec<String>,
    pub transfer_bytes: u64,
    pub estimated_ms: u64,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    WrongAccount,
    Forbidden,
    BoundElsewhere,
    Offline,
    MissingCapability,
    TooLate,
    Eligible,
    Unverified,
    StaleCheck,
    AuthDenied,
    ModelUnavailable,
}

#[derive(Serialize)]
pub struct Assessment {
    pub id: String,
    pub reason: Reason,
}

#[derive(Serialize)]
pub struct Decision {
    pub selected: Option<String>,
    pub assessments: Vec<Assessment>,
}

impl Query {
    fn assess(&self, c: &Candidate) -> Reason {
        if self.account != c.account {
            return Reason::WrongAccount;
        }
        if !self.permitted.contains(&c.id) {
            return Reason::Forbidden;
        }
        if self.bound.as_ref().is_some_and(|b| b != &c.id) {
            return Reason::BoundElsewhere;
        }
        if !c.online {
            return Reason::Offline;
        }
        if !self.requires.iter().all(|t| c.tools.contains(t)) {
            return Reason::MissingCapability;
        }
        if self
            .remaining_ms
            .is_some_and(|remaining| c.estimated_ms > remaining)
        {
            return Reason::TooLate;
        }
        Reason::Eligible
    }

    pub fn decide(&self) -> Result<Decision> {
        self.decide_with(|_| Reason::Eligible)
    }

    pub fn decide_with(&self, readiness: impl Fn(&str) -> Reason) -> Result<Decision> {
        ensure!(
            !self.account.is_empty()
                && !self.requires.is_empty()
                && self.requires.iter().all(|s| !s.trim().is_empty()),
            "account and required capabilities must be nonempty"
        );
        let mut ids = HashSet::new();
        let mut assessments = Vec::new();
        let mut eligible = Vec::new();
        for c in &self.candidates {
            ensure!(
                !c.id.is_empty() && ids.insert(&c.id),
                "missing or duplicate executor ID"
            );
            let reason = match self.assess(c) {
                Reason::Eligible => readiness(&c.id),
                reason => reason,
            };
            if reason == Reason::Eligible {
                eligible.push(c);
            }
            assessments.push(Assessment {
                id: c.id.clone(),
                reason,
            });
        }
        let selected = eligible
            .into_iter()
            .min_by_key(|c| {
                (
                    c.transfer_bytes,
                    self.prefer.as_ref() != Some(&c.id),
                    c.estimated_ms,
                    &c.id,
                )
            })
            .map(|c| c.id.clone());
        Ok(Decision {
            selected,
            assessments,
        })
    }
}
