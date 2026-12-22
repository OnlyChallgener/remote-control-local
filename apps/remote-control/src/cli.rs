//! `devices`, `set` and `ctl`: the device list, the settings and the running
//! node from the command line (for scripts, tests and computers without the
//! lobby window).

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use iroh::EndpointId;
use rc_ident::{
    batch_code::BatchCode,
    conn_code::{ConnCode, Find},
    relay_code::RelayCode,
};

use crate::{
    log, net, node,
    store::{self, Settings, Store},
    vdisplay, vdisplay_driver,
};

#[derive(Args)]
pub struct DevicesArgs {
    /// Device key file (default: device.key in the current user's app data directory).
    #[arg(long)]
    key: Option<PathBuf>,
    /// Also look for devices on the LAN for this many seconds, printing each
    /// as it answers.
    #[arg(long)]
    scan: Option<f64>,
    /// Output machine-readable JSON array.
    #[arg(long)]
    json: bool,
}

pub fn devices(a: DevicesArgs) -> Result<()> {
    // What the running lobby or service shows (its list, also in service mode).
    if a.key.is_none()
        && a.scan.is_none()
        && let Ok(list) = crate::term::devices()
    {
        if a.json {
            let items: Vec<serde_json::Value> = list
                .into_iter()
                .map(|(id, name, status)| {
                    serde_json::json!({
                        "id": id.to_string(),
                        "name": name,
                        "status": status,
                    })
                })
                .collect();
            println!("{}", serde_json::to_string(&items)?);
            return Ok(());
        }
        if list.is_empty() {
            println!("no devices");
        }
        for (id, name, status) in list {
            println!("{name:<16} {status:<12} {id}");
        }
        return Ok(());
    }
    let key = a.key.unwrap_or_else(net::default_key_path);
    let s = Store::load(&store::devices_path(&key))?;
    let me = net::load_key(&key)?.public();
    if a.json && a.scan.is_none() {
        let items: Vec<serde_json::Value> = s
            .listed()
            .map(|d| {
                serde_json::json!({
                    "id": d.id.to_string(),
                    "name": d.name,
                    "role": if d.auto_accept { "my_computer" } else { "trusted" },
                    "addrs": d.addrs.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
                })
            })
            .collect();
        let out = serde_json::json!({
            "self": {
                "id": me.to_string(),
                "name": Settings::load(&store::settings_path(&key)).shown_name(),
                "env": crate::term_proc::env_state(),
            },
            "devices": items,
        });
        println!("{}", serde_json::to_string(&out)?);
        return Ok(());
    }
    println!("this device: {} ({me})", Settings::load(&store::settings_path(&key)).shown_name());
    if s.listed().count() == 0 {
        println!("no devices in the list");
    }
    for d in s.listed() {
        let role = if d.auto_accept { "my computer" } else { "trusted" };
        let addrs: Vec<String> = d.addrs.iter().map(|a| a.to_string()).collect();
        println!("{}  {:<16} {role}  {}", d.id, d.name, addrs.join(" "));
    }
    if let Some(secs) = a.scan {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(scan(Duration::from_secs_f64(secs), &s, &me))?;
    }
    Ok(())
}

/// Queries once a second; prints each device when it first answers.
async fn scan(total: Duration, s: &Store, me: &iroh::EndpointId) -> Result<()> {
    let end = std::time::Instant::now() + total;
    let mut seen = std::collections::BTreeSet::new();
    println!("looking on the LAN for {:.0} s ...", total.as_secs_f64());
    while std::time::Instant::now() < end {
        for f in crate::discovery::scan(Duration::from_secs(1), me).await? {
            if seen.insert(f.id) {
                let listed = s.get(&f.id).is_some();
                log!("found {} {:<16} at {}{}", f.id, f.name, f.addr, if listed { ", in the device list" } else { "" });
            }
        }
    }
    if seen.is_empty() {
        println!("no device answered");
    }
    Ok(())
}

#[derive(Args)]
pub struct CodeArgs {
    /// Issue a reusable `rcb1…` batch enrollment code (replaces any previous batch code) instead of a one-time `rc1…` code.
    #[arg(long)]
    batch: bool,
    /// Batch code lifetime in hours (1..=720, default 24; requires --batch).
    #[arg(long, requires = "batch")]
    ttl: Option<u64>,
    /// Maximum number of devices allowed to enroll (1..=5000, default 50; requires --batch).
    #[arg(long, requires = "batch")]
    max_devices: Option<usize>,
    /// Revoke the active batch enrollment code without removing enrolled devices (requires --batch).
    #[arg(long, requires = "batch", conflicts_with_all = ["ttl", "max_devices"])]
    revoke: bool,
    /// Output machine-readable JSON (code, device_id, addrs, relays).
    #[arg(long)]
    json: bool,
}

/// Requests a one-time `rc1…` connection code (or with `--batch`, a reusable
/// `rcb1…` batch enrollment code) from the running node and prints it to stdout.
pub fn code(a: CodeArgs) -> Result<()> {
    let request = |cmd: &str| -> Result<String> {
        let call = |line: &str| node::call_here(line).context(
            "cannot reach a local Remote Control node; start the lobby, the background service, or `remote-control host` in this session"
        );
        node::Node::check_local_ipc_version(call)?;
        call(cmd)
    };
    if a.batch {
        if a.revoke {
            let reply = request("batch-revoke")?;
            if reply.starts_with("err\t") {
                bail!("the node could not revoke the active batch code");
            }
            if reply.trim() != "ok" {
                bail!("unexpected node reply to batch-revoke request");
            }
            if a.json {
                println!("{}", serde_json::json!({ "revoked": true }));
            } else {
                println!("revoked");
            }
            return Ok(());
        }
        let ttl = a.ttl.unwrap_or(crate::batch::DEFAULT_TTL_HOURS);
        let max_devices = a.max_devices.unwrap_or(crate::batch::DEFAULT_MAX_DEVICES);
        if !(1..=crate::batch::MAX_TTL_HOURS).contains(&ttl) {
            bail!("ttl must be between 1 and {} hours", crate::batch::MAX_TTL_HOURS);
        }
        if !(1..=crate::batch::MAX_DEVICES_CAP).contains(&max_devices) {
            bail!("max-devices must be between 1 and {}", crate::batch::MAX_DEVICES_CAP);
        }
        let reply = request(&format!("batch-code\t{ttl}\t{max_devices}"))?;
        println!("{}", format_batch_code_output(&reply, ttl, max_devices, a.json)?);
        return Ok(());
    }
    let reply = request("code")?;
    println!("{}", format_code_output(&reply, a.json)?);
    Ok(())
}

fn format_batch_code_output(reply: &str, ttl_hours: u64, max_devices: usize, json: bool) -> Result<String> {
    if reply.starts_with("err\t") {
        bail!("the node could not issue a batch enrollment code");
    }
    let code = reply.strip_prefix("ok\t").ok_or_else(|| anyhow!("unexpected node reply to batch-code request"))?.trim();
    let parsed = BatchCode::decode(code).map_err(|_| anyhow!("invalid batch enrollment code returned by node"))?;
    if !json {
        return Ok(code.to_string());
    }
    let (find, relays, public_relay) = match parsed.find {
        Find::Relay(urls) => (
            "relay",
            urls.into_iter().map(|u| u.to_string()).collect::<Vec<_>>(),
            None,
        ),
        Find::Public(idx) => ("public", Vec::new(), Some(idx)),
        Find::Nowhere => ("nowhere", Vec::new(), None),
    };
    let out = serde_json::json!({
        "code": code,
        "controller_id": parsed.controller.to_string(),
        "ttl_hours": ttl_hours,
        "max_devices": max_devices,
        "addrs": parsed.addrs.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "find": find,
        "relays": relays,
        "public_relay": public_relay,
    });
    Ok(serde_json::to_string(&out)?)
}

fn format_code_output(reply: &str, json: bool) -> Result<String> {
    // Never echo a malformed reply: it may still contain a usable invitation.
    if reply.starts_with("err\t") {
        bail!("the node could not issue a connection code; in service mode, open the Remote Control lobby first");
    }
    let code = reply.strip_prefix("ok\t").ok_or_else(|| anyhow!("unexpected node reply to code request"))?.trim();
    let parsed = ConnCode::decode(code).map_err(|_| anyhow!("invalid connection code returned by node"))?;
    if !json {
        return Ok(code.to_string());
    }
    let (find, relays, public_relay) = match parsed.find {
        Find::Relay(urls) => (
            "relay",
            urls.into_iter().map(|u| u.to_string()).collect::<Vec<_>>(),
            None,
        ),
        Find::Public(idx) => ("public", Vec::new(), Some(idx)),
        Find::Nowhere => ("nowhere", Vec::new(), None),
    };
    let out = serde_json::json!({
        "code": code,
        "device_id": parsed.device.to_string(),
        "addrs": parsed.addrs.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "find": find,
        "relays": relays,
        "public_relay": public_relay,
    });
    Ok(serde_json::to_string(&out)?)
}

#[derive(Args)]
pub struct CtlArgs {
    /// The request and its fields (see `node::Node::request`), e.g. `snapshot`,
    /// `code`, `paste <text>`, `auto <id> 1`.
    request: Vec<String>,
}

/// Sends one request to the running node (the service's, else this
/// session's lobby or host) and prints the answer.
pub fn ctl(a: CtlArgs) -> Result<()> {
    if a.request.is_empty() {
        bail!("no request");
    }
    let req = a.request.join("\t");
    let answer = node::call(&req)?;
    print!("{answer}");
    if !answer.ends_with('\n') {
        println!();
    }
    Ok(())
}

pub const SET_HELP: &str = "\
Settings (as on the Settings page; the ones not given stay as they are):
  relay <rcr1…>        join a private relay with its relay code (repeatable; choose primary in Settings)
  allow <id|rc1…|rcb1…> allow a controller without confirmation (\"My PC\"); accepts 64-char hex device ID, rc1… code, or rcb1… batch code (repeatable)
  revoke <id|rc1…>     remove an authorized controller from the device list (repeatable)
  public on|off        public relay assist
  lan on|off           LAN discovery
  name <name>          this computer's name (\"\" for the computer name)
  language auto|zh|en
  boot on|off          start with Windows (service) or at login (macOS)
  lock on|off          lock screen control (background service)
  awake on|off         keep awake on AC power (background service)
  host-only on|off     only be controlled: the lobby leaves out every way of controlling others
  fleet on|off         show fleet management & batch deploy UI in Settings and device menus (off by default)
  ai-admin on|off      allow remote AI / CLI `exec --admin` elevation in service mode (on by default)

The running lobby or background service takes them at once; with neither
running they are saved for the next start. Settings belong to the current user.

Example:
  remote-control set relay rcr1… public off host-only on allow <controller-id-or-rc1-code>";

#[derive(Args)]
pub struct SetArgs {
    /// Change the settings next to this device key file, not the running
    /// lobby's or service's (default: device.key in the current user's app data directory).
    #[arg(long)]
    key: Option<PathBuf>,
    /// Settings and their values, in pairs.
    #[arg(required = true, allow_hyphen_values = true, value_name = "SETTING VALUE")]
    items: Vec<String>,
}

enum DeviceTarget<'a> {
    Normal { id: EndpointId, relays: Vec<String>, addrs: Vec<String> },
    Batch { controller: EndpointId, code: &'a str },
}

fn parse_device_target(value: &str) -> Result<DeviceTarget<'_>> {
    let trimmed = value.trim();
    if let Ok(id) = trimmed.parse::<EndpointId>() {
        return Ok(DeviceTarget::Normal { id, relays: Vec::new(), addrs: Vec::new() });
    }
    if let Some((code, text)) = BatchCode::find(trimmed) {
        return Ok(DeviceTarget::Batch { controller: code.controller, code: text });
    }
    if trimmed.starts_with(rc_ident::batch_code::PREFIX) {
        bail!("invalid batch enrollment code");
    }
    if let Some((code, _)) = ConnCode::find(trimmed) {
        let relays = match code.find {
            Find::Relay(urls) => urls.into_iter().map(|u| u.to_string()).collect(),
            Find::Public(_) | Find::Nowhere => Vec::new(),
        };
        let addrs = code.addrs.into_iter().map(|a| a.to_string()).collect();
        return Ok(DeviceTarget::Normal { id: code.device, relays, addrs });
    }
    bail!("expected a device ID (from `remote-control id` or Settings), connection code, or valid batch enrollment code");
}

/// The node requests for `set`'s pairs, each with what it sets: the name
/// first (a relay shows it), then the switches, then the relays last to
/// first, so that the first one given ends up the chosen one, then device
/// allow/revoke changes in the order given. Nothing is sent when a pair is wrong.
fn set_requests(items: &[String]) -> Result<Vec<(String, String)>> {
    let mut name = Vec::new();
    let mut switches = Vec::new();
    let mut relays = Vec::new();
    let mut devices = Vec::new();
    let mut it = items.iter();
    while let Some(key) = it.next() {
        if key.trim_start().starts_with(rc_ident::batch_code::PREFIX) {
            bail!("pass a batch enrollment code as the value of `set allow`");
        }
        let value = it.next().ok_or_else(|| anyhow!("`{key}` needs a value"))?;
        let value = value.replace(['\t', '\r', '\n'], " ").trim().to_string();
        if !matches!(key.as_str(), "allow" | "revoke") && BatchCode::find(&value).is_some() {
            bail!("pass a batch enrollment code as the value of `set allow`");
        }
        let on = || match value.as_str() {
            "on" => Ok(1),
            "off" => Ok(0),
            _ => Err(anyhow!("`{key}` is on or off, not `{value}`")),
        };
        match key.as_str() {
            "relay" => {
                if RelayCode::find(&value).is_none() {
                    bail!("`{value}` is not a relay code (relay codes start with rcr1; copy it again from the relay)");
                }
                relays.push(("relay".to_string(), format!("relay-claim\t{value}")));
            }
            "allow" => match parse_device_target(&value)? {
                DeviceTarget::Normal { id, relays, addrs } => devices.push((
                    format!("allow {}", id.fmt_short()),
                    format!("allow-device\t{id}\t{}\t{}", relays.join(","), addrs.join(",")),
                )),
                DeviceTarget::Batch { controller, code } => {
                    devices.push((format!("allow {}", controller.fmt_short()), format!("allow-batch\t{code}")));
                }
            },
            "revoke" => match parse_device_target(&value)? {
                DeviceTarget::Normal { id, .. } => {
                    devices.push((format!("revoke {}", id.fmt_short()), format!("revoke-device\t{id}")));
                }
                DeviceTarget::Batch { .. } => {
                    bail!("`revoke` needs a device ID or a single-use connection code; `remote-control code --batch --revoke` revokes an enrollment code");
                }
            },
            "name" => name.push((format!("name {value}"), format!("set-name\t{value}"))),
            "language" => {
                if !matches!(value.as_str(), "auto" | "zh" | "en") {
                    bail!("`language` is auto, zh or en, not `{value}`");
                }
                switches.push((format!("language {value}"), format!("set-language\t{value}")));
            }
            "public" | "lan" | "boot" | "lock" | "awake" | "host-only" | "fleet" | "ai-admin" => {
                switches.push((format!("{key} {value}"), format!("set\t{key}\t{}", on()?)));
            }
            _ => bail!("unknown setting `{key}` (one of relay, allow, revoke, public, lan, name, language, boot, lock, awake, host-only, fleet, ai-admin)"),
        }
    }
    relays.reverse();
    Ok(name.into_iter().chain(switches).chain(relays).chain(devices).collect())
}

/// Hands the settings to the running node, or with none running here (or
/// with `--key`) applies pure local file mutations directly on disk and only
/// boots a temporary node when a request needs the network (`relay-claim`).
pub fn set(a: SetArgs) -> Result<()> {
    let requests = set_requests(&a.items)?;
    let offline = a.key.is_some() || node::call_here("peek").is_err();
    if offline && !requests.iter().any(|(_, line)| line.starts_with("relay-claim\t")) {
        let key_path = a.key.unwrap_or_else(net::default_key_path);
        return apply_offline_set(&key_path, &requests);
    }
    let mut here = None;
    if offline {
        crate::stats::QUIET.store(true, std::sync::atomic::Ordering::Relaxed);
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        let mut opts = crate::host::HostArgs::defaults().node_options(false);
        opts.lan = false;
        opts.manage_vdisplays = false;
        if let Some(k) = a.key {
            opts.key = k;
        }
        let n = rt.block_on(node::Node::start(opts)).context("start remote-control")?;
        here = Some((rt, n));
    }
    let result = submit_set_requests(&requests, |line| match &here {
        Some((_, n)) => Ok(n.request(line)),
        None => node::call_here(line),
    });
    if let Some((rt, n)) = here {
        rt.block_on(n.stop());
        rt.shutdown_timeout(Duration::from_secs(1));
    }
    result
}

/// Applies local settings, device-list, and pending-enrollment updates directly
/// to disk without starting a Tokio runtime or iroh `Node`.
fn apply_offline_set(key_path: &std::path::Path, requests: &[(String, String)]) -> Result<()> {
    let settings_path = store::settings_path(key_path);
    let devices_path = store::devices_path(key_path);
    let pending_path = crate::batch::pending_path(key_path);
    let mut settings: Option<Settings> = None;
    let mut devices: Option<Store> = None;
    let mut pending: Option<crate::batch::PendingEnrolls> = None;
    let mut me: Option<EndpointId> = None;

    for (what, line) in requests {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "set-name" => {
                let s = settings.get_or_insert_with(|| Settings::load(&settings_path));
                s.name = store::clean(f.get(1).copied().unwrap_or(""));
                s.save_node(&settings_path).with_context(|| what.clone())?;
                println!("{what}: ok");
            }
            "set-language" => {
                let s = settings.get_or_insert_with(|| Settings::load(&settings_path));
                s.language = crate::i18n::LangPref::parse(f.get(1).copied().unwrap_or(""));
                s.save_node(&settings_path).with_context(|| what.clone())?;
                println!("{what}: ok");
            }
            "set" => {
                let key = f.get(1).copied().unwrap_or("");
                let on = f.get(2) == Some(&"1");
                let s = settings.get_or_insert_with(|| Settings::load(&settings_path));
                match key {
                    "public" => s.public_relays = on,
                    "lan" => s.lan_visible = on,
                    "boot" => s.boot_online = on,
                    "lock" => s.lock_control = on,
                    "awake" => s.stay_awake = on,
                    "host-only" => s.host_only = on,
                    "fleet" => s.fleet_mode = on,
                    "ai-admin" => s.ai_admin = on,
                    _ => bail!("{what}: unknown settings key {key}"),
                }
                s.save_node(&settings_path).with_context(|| what.clone())?;
                println!("{what}: ok");
            }
            "allow-device" => {
                let id: EndpointId = f.get(1).and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("{what}: bad id"))?;
                let local_id = match me {
                    Some(m) => m,
                    None => *me.insert(net::load_key(key_path)?.public()),
                };
                if id == local_id {
                    bail!("{what}: cannot allow this device itself");
                }
                let p = pending.get_or_insert_with(|| crate::batch::PendingEnrolls::load(&pending_path));
                if p.remove(&id) {
                    p.save(&pending_path).with_context(|| what.clone())?;
                }
                let st = match devices.as_mut() {
                    Some(st) => st,
                    None => devices.insert(Store::load(&devices_path)?),
                };
                let d = st.add(id);
                d.auto_accept = true;
                d.tell = true;
                for u in f.get(2).copied().unwrap_or("").split(',').filter_map(|s| s.trim().parse::<iroh::RelayUrl>().ok()) {
                    if !d.relays.contains(&u) {
                        d.relays.push(u);
                    }
                }
                for addr in f.get(3).copied().unwrap_or("").split(',').filter_map(|s| s.trim().parse::<std::net::SocketAddr>().ok()) {
                    if !d.addrs.contains(&addr) {
                        d.addrs.push(addr);
                    }
                }
                st.save().with_context(|| what.clone())?;
                println!("{what}: ok ({})", id.fmt_short());
            }
            "allow-batch" => {
                let code = BatchCode::decode(f.get(1).copied().unwrap_or(""))
                    .map_err(|_| anyhow!("{what}: invalid batch enrollment code"))?;
                let local_id = match me {
                    Some(m) => m,
                    None => *me.insert(net::load_key(key_path)?.public()),
                };
                if code.controller == local_id {
                    bail!("{what}: cannot allow this device itself");
                }
                let p = pending.get_or_insert_with(|| crate::batch::PendingEnrolls::load(&pending_path));
                p.insert_code(code);
                p.save(&pending_path).with_context(|| what.clone())?;
                println!("{what}: batch enrollment queued");
            }
            "revoke-device" => {
                let id: EndpointId = f.get(1).and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("{what}: bad id"))?;
                let p = pending.get_or_insert_with(|| crate::batch::PendingEnrolls::load(&pending_path));
                if p.remove(&id) {
                    p.save(&pending_path).with_context(|| what.clone())?;
                }
                let st = match devices.as_mut() {
                    Some(st) => st,
                    None => devices.insert(Store::load(&devices_path)?),
                };
                let removed = st.forget(&id);
                if removed {
                    st.save().with_context(|| what.clone())?;
                }
                let detail = if removed {
                    id.fmt_short().to_string()
                } else {
                    format!("{} (not listed)", id.fmt_short())
                };
                println!("{what}: ok ({detail})");
            }
            other => bail!("{what}: unsupported offline request `{other}`"),
        }
    }
    Ok(())
}

fn submit_set_requests(requests: &[(String, String)], mut request: impl FnMut(&str) -> Result<String>) -> Result<()> {
    let needs_batch = requests.iter().any(|(_, line)| line.starts_with("allow-batch\t"));
    // Check before touching settings: an older node must not apply host-only
    // mode and then leave the machine waiting for enrollment it can't do.
    if needs_batch {
        node::Node::check_local_ipc_version(&mut request)?;
    }
    for (what, line) in requests {
        if line.starts_with("allow-batch\t") {
            let answer = request(line).map_err(|_| anyhow!("{what}: could not submit batch enrollment"))?;
            if answer.trim() != "ok" && !answer.starts_with("ok\t") {
                bail!("{what}: the node did not accept batch enrollment");
            }
            println!("{what}: batch enrollment queued");
            continue;
        }
        let answer = request(line).with_context(|| what.clone())?;
        match answer.split_once('\t') {
            Some(("ok", rest)) if !rest.trim().is_empty() => println!("{what}: ok ({})", rest.trim()),
            Some(("ok", _)) => println!("{what}: ok"),
            _ if answer == "ok" => println!("{what}: ok"),
            Some(("err", e)) => bail!("{what}: {e}"),
            _ => bail!("{what}: unexpected answer {answer:?}"),
        }
    }
    Ok(())
}

#[derive(Args)]
pub struct VdisplayArgs {
    /// Device key file (default: device.key in the current user's app data directory); used when no node is running.
    #[arg(long)]
    key: Option<PathBuf>,
    #[command(subcommand)]
    cmd: VdisplayCmd,
}

#[derive(Subcommand)]
enum VdisplayCmd {
    /// Show whether the SudoVDA driver is installed and how many virtual displays are active.
    Status,
    /// Install the SudoVDA virtual display driver (admin or background service).
    Install,
    /// Close all virtual displays and uninstall the SudoVDA driver.
    Uninstall,
    /// Create a persistent virtual display (default 60 Hz).
    Add {
        width: u16,
        height: u16,
        #[arg(default_value_t = vdisplay::DEFAULT_HZ)]
        hz: u16,
    },
    /// List all virtual displays (slot, name, spec, type).
    List,
    /// Close the virtual display with the given slot number from `list`.
    Close {
        slot: u8,
    },
}

fn parse_node_reply(reply: &str) -> Result<&str> {
    if reply == "ok" {
        return Ok("");
    }
    if let Some(rest) = reply.strip_prefix("ok\t") {
        return Ok(rest);
    }
    if let Some(err) = reply.strip_prefix("err\t") {
        bail!("{err}");
    }
    bail!("unexpected node reply: {reply:?}")
}

pub fn vdisplay(a: VdisplayArgs) -> Result<()> {
    let cfg_path = vdisplay::config_path(&a.key.unwrap_or_else(net::default_key_path));
    match a.cmd {
        VdisplayCmd::Status => vdisplay_status(&cfg_path),
        VdisplayCmd::Install => vdisplay_install(),
        VdisplayCmd::Uninstall => vdisplay_uninstall(&cfg_path),
        VdisplayCmd::Add { width, height, hz } => vdisplay_add(&cfg_path, width, height, hz),
        VdisplayCmd::List => vdisplay_list(&cfg_path),
        VdisplayCmd::Close { slot } => vdisplay_close(&cfg_path, slot),
    }
}

fn vdisplay_status(cfg_path: &std::path::Path) -> Result<()> {
    if let Ok(raw) = node::call("vdisplay-status")
        && let Ok(body) = parse_node_reply(&raw)
    {
        let f: Vec<&str> = body.split('\t').collect();
        let state = f.first().copied().unwrap_or("not_installed");
        let count: usize = f.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let err = f.get(5).copied().unwrap_or("");
        let state_label = match state {
            "installed" => "已安装 (SudoVDA)",
            "installing" => "安装中",
            "failed" => "安装失败",
            _ => "未安装",
        };
        println!("虚拟屏驱动: {state_label}");
        if state == "failed" && !err.is_empty() {
            println!("失败原因:   {err}");
        }
        if state == "not_installed" || state == "failed" {
            print_vdisplay_variant();
        }
        println!("当前虚拟屏: {count} / {}", vdisplay::MAX_VIRTUAL_DISPLAYS);
        return Ok(());
    }

    let installed = vdisplay_driver::driver_installed();
    let cfg = vdisplay::PersistentConfig::load(cfg_path);
    println!(
        "虚拟屏驱动: {}",
        if installed { "已安装 (SudoVDA)" } else { "未安装" }
    );
    if !installed {
        print_vdisplay_variant();
    }
    println!("当前虚拟屏: 0 / {}（后台服务或主程序未运行）", vdisplay::MAX_VIRTUAL_DISPLAYS);
    if !cfg.displays.is_empty() {
        println!("已保存常驻屏: {} 块（启动后自动恢复）", cfg.displays.len());
    }
    Ok(())
}

fn print_vdisplay_variant() {
    match vdisplay_driver::selected_variant_label() {
        Ok(label) => println!("适用驱动:   {label}"),
        Err(e) => println!("驱动不可用: {e:#}"),
    }
}

fn vdisplay_install() -> Result<()> {
    vdisplay_driver::check_install_supported()?;
    if vdisplay_driver::driver_installed() {
        let _ = node::call("vdisplay-status");
        println!("虚拟屏驱动已安装 (SudoVDA)");
        return Ok(());
    }
    if let Ok(raw) = node::call("vdisplay-install") {
        if parse_node_reply(&raw).is_ok() {
            println!("虚拟屏驱动安装成功 (SudoVDA)");
            return Ok(());
        }
        if !vdisplay_driver::is_elevated() {
            parse_node_reply(&raw)?;
        }
    }
    if vdisplay_driver::is_elevated() {
        vdisplay_driver::install_driver()?;
        let _ = node::call("vdisplay-status");
        println!("虚拟屏驱动安装成功 (SudoVDA)");
        return Ok(());
    }
    bail!("安装虚拟屏驱动需要管理员权限（请以管理员身份运行，或先安装后台服务）")
}

fn vdisplay_uninstall(cfg_path: &std::path::Path) -> Result<()> {
    // Try delegating to the running node first (works directly when the background service runs as SYSTEM).
    if let Ok(raw) = node::call("vdisplay-uninstall") {
        if parse_node_reply(&raw).is_ok() {
            println!("虚拟屏驱动已卸载");
            return Ok(());
        }
        // Running node may be a non-elevated lobby; if we are elevated, ask it to close
        // displays first, then uninstall directly.
        if vdisplay_driver::is_elevated() {
            if let Ok(list_raw) = node::call("vdisplay-list")
                && let Ok(body) = parse_node_reply(&list_raw)
            {
                for line in body.lines() {
                    let f: Vec<&str> = line.split('\t').collect();
                    if f.first() == Some(&"vdisp")
                        && let Some(slot) = f.get(1)
                    {
                        let _ = node::call(&format!("vdisplay-close\t{slot}"));
                    }
                }
            }
            vdisplay_driver::uninstall_driver()?;
            clear_saved_persistent_displays(cfg_path);
            println!("虚拟屏驱动已卸载");
            return Ok(());
        }
        parse_node_reply(&raw)?;
    }

    vdisplay_driver::uninstall_driver()?;
    clear_saved_persistent_displays(cfg_path);
    println!("虚拟屏驱动已卸载");
    Ok(())
}

fn clear_saved_persistent_displays(cfg_path: &std::path::Path) {
    let mut cfg = vdisplay::PersistentConfig::load(cfg_path);
    if !cfg.displays.is_empty() {
        cfg.displays.clear();
        let _ = cfg.save(cfg_path);
    }
}

fn vdisplay_add(cfg_path: &std::path::Path, width: u16, height: u16, hz: u16) -> Result<()> {
    let (w, h, hz) = vdisplay::validate_spec(width, height, hz)?;
    match node::call(&format!("vdisplay-add\t{w}\t{h}\t{hz}")) {
        Ok(raw) => {
            let body = parse_node_reply(&raw)?;
            let f: Vec<&str> = body.split('\t').collect();
            let slot = f.first().copied().unwrap_or("?");
            let dev = f.get(2).copied().unwrap_or("");
            let aw = f.get(3).copied().unwrap_or("");
            let ah = f.get(4).copied().unwrap_or("");
            let ahz = f.get(5).copied().unwrap_or("");
            println!("已创建 虚拟屏 {slot}（{aw}×{ah} · {ahz}Hz，常驻，{dev}）");
            Ok(())
        }
        Err(_) => {
            if !vdisplay_driver::driver_installed() {
                bail!("未安装虚拟屏驱动（请先运行 remote-control vdisplay install）");
            }
            let mut cfg = vdisplay::PersistentConfig::load(cfg_path);
            let Some(slot) = cfg.next_free_slot() else {
                bail!("最多 {} 块虚拟屏", vdisplay::MAX_VIRTUAL_DISPLAYS);
            };
            cfg.last_width = w;
            cfg.last_height = h;
            cfg.last_hz = hz;
            cfg.displays.push(vdisplay::SavedPersistentDisplay {
                slot,
                width: w,
                height: h,
                hz,
                dpi_percent: 0,
            });
            cfg.displays.sort_by_key(|d| d.slot);
            cfg.save(cfg_path)?;
            println!("已保存 虚拟屏 {slot}（{w}×{h} · {hz}Hz，常驻）");
            println!("提示：当前未运行后台服务或主程序，启动 remote-control 后将自动创建该屏幕。");
            Ok(())
        }
    }
}

fn vdisplay_list(cfg_path: &std::path::Path) -> Result<()> {
    match node::call("vdisplay-list") {
        Ok(raw) => {
            let body = parse_node_reply(&raw)?;
            let rows: Vec<Vec<&str>> = body
                .lines()
                .filter(|l| l.starts_with("vdisp\t"))
                .map(|l| l.split('\t').collect())
                .collect();
            if rows.is_empty() {
                println!("当前没有虚拟屏");
                return Ok(());
            }
            println!("{:<4} {:<10} {:<18} {}", "序号", "名字", "规格", "类型");
            for f in rows {
                let slot = f.get(1).copied().unwrap_or("?");
                let w = f.get(4).copied().unwrap_or("0");
                let h = f.get(5).copied().unwrap_or("0");
                let hz = f.get(6).copied().unwrap_or("60");
                let kind = f
                    .get(8)
                    .and_then(|k| vdisplay::DisplayKind::from_str(k))
                    .map_or("未知", |k| k.label_zh());
                let name = format!("虚拟屏 {slot}");
                let spec = format!("{w}×{h} · {hz}Hz");
                println!("{:<4} {:<10} {:<18} {}", slot, name, spec, kind);
            }
            Ok(())
        }
        Err(_) => {
            let cfg = vdisplay::PersistentConfig::load(cfg_path);
            if cfg.displays.is_empty() {
                println!("当前没有虚拟屏（后台服务或主程序未运行）");
                return Ok(());
            }
            println!("{:<4} {:<10} {:<18} {}", "序号", "名字", "规格", "类型");
            for d in &cfg.displays {
                let name = format!("虚拟屏 {}", d.slot);
                let spec = format!("{}×{} · {}Hz", d.width, d.height, d.hz);
                println!("{:<4} {:<10} {:<18} 常驻（待启动恢复）", d.slot, name, spec);
            }
            Ok(())
        }
    }
}

fn vdisplay_close(cfg_path: &std::path::Path, slot: u8) -> Result<()> {
    match node::call(&format!("vdisplay-close\t{slot}")) {
        Ok(raw) => {
            parse_node_reply(&raw)?;
            println!("已关闭 虚拟屏 {slot}");
            Ok(())
        }
        Err(_) => {
            let mut cfg = vdisplay::PersistentConfig::load(cfg_path);
            let before = cfg.displays.len();
            cfg.displays.retain(|d| d.slot != slot);
            if cfg.displays.len() == before {
                bail!("没有序号为 {slot} 的虚拟屏");
            }
            cfg.save(cfg_path)?;
            println!("已移除已保存的 虚拟屏 {slot}");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    fn lines(s: &[&str]) -> Vec<String> {
        set_requests(&items(s)).unwrap().into_iter().map(|(_, l)| l).collect()
    }

    #[test]
    fn set_pairs_become_requests() {
        let a = RelayCode { urls: vec!["https://203.0.113.7:7843".parse().unwrap()], claim_key: [1; 16] }.encode();
        let b = RelayCode { urls: vec!["https://203.0.113.8:7843".parse().unwrap()], claim_key: [2; 16] }.encode();
        assert_eq!(
            lines(&["relay", &a, "public", "off", "relay", &b, "host-only", "on", "name", "财务-01"]),
            [
                "set-name\t财务-01".to_string(),
                "set\tpublic\t0".into(),
                "set\thost-only\t1".into(),
                format!("relay-claim\t{b}"),
                format!("relay-claim\t{a}"),
            ],
            "the name first, the first relay last (it ends up the chosen one)"
        );
        assert_eq!(lines(&["lan", "on", "language", "en", "name", ""]), ["set-name\t", "set\tlan\t1", "set-language\ten"]);
        assert_eq!(lines(&["name", "a\tb"]), ["set-name\ta b"]);
    }

    #[test]
    fn allow_and_revoke_accept_id_and_conn_code() {
        let secret = iroh::SecretKey::from_bytes(&[7u8; 32]);
        let id = secret.public();
        let code = ConnCode {
            device: id,
            token: [9u8; 8],
            find: Find::Relay(vec!["https://203.0.113.7:7843".parse().unwrap()]),
            addrs: vec!["192.168.1.10:5555".parse().unwrap()],
        }
        .encode();
        let id_str = id.to_string();
        assert_eq!(
            lines(&["allow", &id_str, "allow", &code, "revoke", &code]),
            [
                format!("allow-device\t{id}\t\t"),
                format!("allow-device\t{id}\thttps://203.0.113.7:7843/\t192.168.1.10:5555"),
                format!("revoke-device\t{id}"),
            ]
        );
    }

    #[test]
    fn wrong_pairs_change_nothing() {
        for bad in [
            &["public"][..],
            &["public", "no"],
            &["relay", "https://203.0.113.7:7843"],
            &["allow", "not-an-id"],
            &["revoke", "rc1bad"],
            &["language", "fr"],
            &["colour", "on"],
            &["lan", "off", "relay", "rcr1xyz"],
        ] {
            assert!(set_requests(&items(bad)).is_err(), "{bad:?}");
        }
    }

    fn code_fixture() -> ConnCode {
        ConnCode {
            device: iroh::SecretKey::from_bytes(&[11; 32]).public(),
            token: [3; 8],
            find: Find::Public(2),
            addrs: vec!["192.168.1.20:51820".parse().unwrap(), "10.66.66.2:51820".parse().unwrap()],
        }
    }

    #[test]
    fn code_output_plain_and_json() {
        let fixture = code_fixture();
        let encoded = fixture.encode();
        let reply = format!("ok\t  {encoded}\r\n");
        assert_eq!(format_code_output(&reply, false).unwrap(), encoded);

        let parsed: serde_json::Value = serde_json::from_str(&format_code_output(&reply, true).unwrap()).unwrap();
        assert_eq!(parsed["code"], encoded);
        assert_eq!(parsed["device_id"], fixture.device.to_string());
        assert_eq!(parsed["find"], "public");
        assert_eq!(parsed["public_relay"], 2);
        assert_eq!(parsed["relays"], serde_json::json!([]));
        assert_eq!(
            parsed["addrs"],
            serde_json::json!(["192.168.1.20:51820", "10.66.66.2:51820"])
        );
    }

    #[test]
    fn code_output_rejects_invalid_reply() {
        let code = code_fixture().encode();
        for reply in [
            "ok\t".to_string(),
            "ok\tnot-a-code".into(),
            format!("ok\tuse {code}"),
            format!("ok\t{code} trailing text"),
            format!("ok\t{code}\t{code}"),
            format!("ok\t{}", &code[..code.len() - 1]),
            code.clone(),
            format!("bad\t{code}"),
            format!("err\t{code}"),
        ] {
            for json in [false, true] {
                let err = format_code_output(&reply, json).unwrap_err().to_string();
                assert!(!err.contains("rc1"));
            }
        }
    }

    #[test]
    fn code_output_explains_closed_lobby() {
        let closed = format_code_output("err\tOpen the Remote Control lobby before generating a connection code", true);
        assert!(closed.unwrap_err().to_string().contains("open the Remote Control lobby"));
    }

    #[test]
    fn allow_accepts_batch_code_and_revoke_rejects_it_without_leaking() {
        let ctrl = iroh::SecretKey::from_bytes(&[19u8; 32]).public();
        let bcode = BatchCode {
            controller: ctrl,
            token: [0xAB; 16],
            find: Find::Relay(vec!["https://203.0.113.7:7843".parse().unwrap()]),
            addrs: vec!["192.168.1.55:5555".parse().unwrap()],
        }
        .encode();
        let reqs = lines(&["allow", &bcode]);
        assert_eq!(reqs, [format!("allow-batch\t{bcode}")]);
        let rev_err = set_requests(&items(&["revoke", &bcode])).unwrap_err().to_string();
        assert!(!rev_err.contains(&bcode));
        let bad_err = set_requests(&items(&["allow", &bcode[..bcode.len() - 2]])).unwrap_err().to_string();
        assert!(!bad_err.contains("rcb1") && !bad_err.contains(&bcode[..12]));
        for args in [&[bcode.as_str()][..], &["relay", bcode.as_str()][..], &["name", bcode.as_str()][..]] {
            assert!(!set_requests(&items(args)).unwrap_err().to_string().contains(&bcode));
        }
    }

    #[test]
    fn old_node_never_receives_settings_when_batch_is_requested() {
        let requests = [
            ("host-only on".into(), "set\thost-only\t1".into()),
            ("allow demo".into(), "allow-batch\tfixture".into()),
        ];
        let mut seen = Vec::new();
        let error = submit_set_requests(&requests, |line| {
            seen.push(line.to_owned());
            Ok(format!("ok\t{}", node::Node::LOCAL_IPC_VERSION + 1))
        }).unwrap_err();
        assert_eq!(seen, ["ipc-version"]);
        assert!(error.to_string().contains("update and restart"));

        seen.clear();
        submit_set_requests(&requests, |line| {
            seen.push(line.to_owned());
            Ok(match line {
                "ipc-version" => format!("ok\t{}", node::Node::LOCAL_IPC_VERSION),
                _ if line.starts_with("allow-batch\t") => "ok\t1234abcd".into(),
                _ => "ok".into(),
            })
        }).unwrap();
        assert_eq!(seen, ["ipc-version", "set\thost-only\t1", "allow-batch\tfixture"]);
    }

    #[test]
    fn batch_code_output_plain_json_and_no_leak() {
        let ctrl = iroh::SecretKey::from_bytes(&[23u8; 32]).public();
        let bcode = BatchCode {
            controller: ctrl,
            token: [0x11; 16],
            find: Find::Public(1),
            addrs: vec!["10.0.0.2:5555".parse().unwrap()],
        }
        .encode();
        let reply = format!("ok\t{bcode}\n");
        assert_eq!(format_batch_code_output(&reply, 24, 50, false).unwrap(), bcode);
        let parsed: serde_json::Value =
            serde_json::from_str(&format_batch_code_output(&reply, 24, 50, true).unwrap()).unwrap();
        assert_eq!(parsed["code"], bcode);
        assert_eq!(parsed["controller_id"], ctrl.to_string());
        assert_eq!(parsed["ttl_hours"], 24);
        assert_eq!(parsed["max_devices"], 50);

        for bad in [
            "ok\t".to_string(),
            format!("err\t{bcode}"),
            format!("ok\t{}", &bcode[..bcode.len() - 1]),
        ] {
            let err = format_batch_code_output(&bad, 24, 50, false).unwrap_err().to_string();
            assert!(!err.contains("rcb1"));
        }
    }
}
