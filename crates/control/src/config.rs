use anyhow::{Context, Result};
use std::env;
use std::net::SocketAddr;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub allow_nonlocal: bool,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let bind = env::var("ROAMSHIFT_BIND").unwrap_or_else(|_| "127.0.0.1:7480".into());
        let bind: SocketAddr = bind.parse().context("ROAMSHIFT_BIND must be host:port")?;
        let allow_nonlocal = matches!(
            env::var("ROAMSHIFT_ALLOW_NONLOCAL").ok().as_deref(),
            Some("1" | "true" | "TRUE")
        );
        Ok(Self {
            bind,
            allow_nonlocal,
        })
    }
}
