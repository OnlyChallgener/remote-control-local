//! Windows self-use lobby: the registered service owns its identity and lifetime.
//! An ordinary launch reads SCM and local IPC; it never installs or replaces a service.
use anyhow::{Result, ensure};
use std::time::Duration;
use crate::{install, node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner { None, This, Other, Unknown }

pub(super) fn owner() -> Owner {
    match install::try_service_exe() {
        Ok(None) => Owner::None,
        Ok(Some(path)) => match install::live_exe() {
            Ok(me) if install::same_file(&me, &path) => Owner::This,
            Ok(_) => Owner::Other,
            Err(_) => Owner::Unknown,
        },
        Err(_) => Owner::Unknown,
    }
}

pub(super) fn path_hint() -> &'static str {
    crate::i18n::tr("请打开已安装后台服务所在目录的程序；未切换服务。", "Open the executable in the installed service directory. The service was not switched.")
}
pub(super) fn version_hint() -> &'static str {
    crate::i18n::tr("后台服务与当前程序不兼容；请在安装目录使用同一版本。", "The service and lobby are incompatible. Use the same build in the installation directory.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Plan { Local, Attach, Wait, Foreign, Unknown }
pub(super) fn plan(owner: Owner, running: bool) -> Plan {
    match owner {
        Owner::None if running => Plan::Unknown, // SCM changed between the two reads.
        Owner::None => Plan::Local,
        Owner::Other => Plan::Foreign,
        Owner::Unknown => Plan::Unknown,
        Owner::This if running => Plan::Attach,
        Owner::This => Plan::Wait,
    }
}

// Only an explicit install may replace another service. A healthy re-click is a no-op.
pub(super) fn needs_install(owner: Owner, healthy: impl FnOnce() -> bool) -> bool {
    owner != Owner::This || !healthy()
}
pub(super) fn incompatible_error(error: &str) -> bool {
    error == version_hint() || error.starts_with("unknown snapshot record:")
        || (error.starts_with("invalid ") && error.ends_with(" snapshot row"))
}

pub(super) fn verify(mut call: impl FnMut(&str) -> Result<String>) -> Result<()> {
    // Some older releases share an IPC major but their snapshot row widths differ.
    let version = call("version")?;
    ensure!(version.strip_prefix("ok\n").is_some_and(|v| v.trim_end_matches(['\r','\n']) == crate::release::APP_VERSION),
        "{}", version_hint());
    node::Node::check_local_ipc_version(call).map_err(|_| anyhow::anyhow!("{}", version_hint()))
}
pub(super) fn verified_call(cmd: &str, wait: Duration) -> Result<String> {
    ensure!(owner() == Owner::This, "{}", path_hint());
    verify(|probe| crate::pipe::call(node::PIPE, probe, Duration::from_secs(1)))?;
    crate::pipe::call(node::PIPE, cmd, wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_service_launch_only_attaches_to_registered_owner() {
        assert_eq!(plan(Owner::This,true), Plan::Attach);
        assert_eq!(plan(Owner::This,false), Plan::Wait);
        for running in [true,false] {
            assert_eq!(plan(Owner::Other,running), Plan::Foreign);
            assert_eq!(plan(Owner::Unknown,running), Plan::Unknown);
            assert_eq!(plan(Owner::None,running), if running { Plan::Unknown } else { Plan::Local });
        }
    }
    #[test]
    fn local_service_explicit_install_preserves_healthy_service_and_repairs_mismatch() {
        assert!(!needs_install(Owner::This, || true));
        assert!(needs_install(Owner::This, || false));
        assert!(needs_install(Owner::Other, || panic!("never query foreign service")));
        assert!(needs_install(Owner::None, || panic!("no service to query")));
    }
    #[test]
    fn local_service_invalid_snapshot_is_not_a_transient_connection_error() {
        let old = super::super::backend::parse_snap("settings\t1\t2");
        assert!(incompatible_error(&old.err().unwrap().to_string()));
        assert!(!incompatible_error("connection timed out"));
    }
    #[test]
    fn local_service_never_reads_or_writes_a_mismatched_backend() {
        let version = format!("ok\n{}\n",crate::release::APP_VERSION);
        let ipc = format!("ok\t{}",node::Node::LOCAL_IPC_VERSION);
        for (v,i,allowed,calls) in [
            (version.as_str(),ipc.as_str(),true,2), ("ok\n1.3.7-rc.1\n",ipc.as_str(),false,1),
            (version.as_str(),"ok\t999",false,2), ("ok\tsettings\tstale",ipc.as_str(),false,1),
        ] {
            let mut probes = Vec::new();
            let result = verify(|q| { probes.push(q.to_owned()); Ok(if q=="version" {v} else {i}.into()) });
            assert_eq!(result.is_ok(),allowed);
            assert_eq!(probes.len(),calls);
        }
    }
}
