//! Linux headless entry points. No lobby, display pipeline or installer.
use anyhow::Result;
use clap::Args;
use iroh::EndpointId;
use std::path::PathBuf;

use crate::{goaway, net, node};

#[derive(Args)]
pub struct HostArgs {
    /// Add this trusted device id to the auto-accept list (repeatable).
    #[arg(long)]
    allow: Vec<EndpointId>,
    /// Path to the device key.
    #[arg(long)]
    key: Option<PathBuf>,
    /// Disable LAN discovery.
    #[arg(long)]
    no_lan: bool,
}

#[cfg(linux_desktop)]
pub async fn start(key: Option<PathBuf>, allow: Vec<EndpointId>, lan: bool) -> Result<node::Node> {
    node::start_local(node::Options {
        key: key.unwrap_or_else(net::default_key_path),
        service: false,
        allow,
        lan,
    }).await
}

pub fn run(args: HostArgs) -> Result<()> {
    goaway::install(false);
    let opts = node::Options {
        key: args.key.unwrap_or_else(net::default_key_path),
        service: false,
        allow: args.allow,
        lan: !args.no_lan,
    };
    let r = crate::runtime()?.block_on(node::run_headless(opts));
    crate::leave_after_goodbye(r)
}

pub fn devices() -> Result<()> {
    for (id, name, status) in crate::term::devices()? {
        println!("{id}\t{status}\t{name}");
    }
    Ok(())
}
