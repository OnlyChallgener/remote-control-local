// Build-time policy shared by the Windows executable and Android Rust peer.
use std::env;

pub fn configure(supported: bool) -> (Option<u64>, String) {
    println!("cargo:rerun-if-env-changed=RC_DISTRIBUTION");
    println!("cargo:rerun-if-env-changed=RC_BUILD_VERSION");
    println!("cargo:rerun-if-changed=../../local-build.properties");
    println!("cargo:rerun-if-changed=../../tools/local-build.rs");
    println!("cargo:rustc-check-cfg=cfg(rc_local_build)");
    let profile = include_str!("../local-build.properties");
    let value = |key: &str| profile.lines()
        .filter_map(|line| line.trim().split_once('='))
        .find_map(|(k,v)| (k == key).then_some(v.trim())).expect("missing local build property");
    let requested = env::var("RC_BUILD_VERSION").ok()
        .map(|s| s.trim().trim_start_matches('v').to_owned()).filter(|s| !s.is_empty());
    let local = match env::var("RC_DISTRIBUTION").as_deref() {
        Ok("local") => supported,
        Ok("upstream") | Err(env::VarError::NotPresent) => false,
        _ => panic!("RC_DISTRIBUTION must be local or upstream"),
    };
    let mut fixed_version = None;
    let version = if local {
        let v = value("version");
        let serial = value("serial");
        let serial_code: u32 = serial.parse().expect("invalid local build serial");
        assert!(serial == serial_code.to_string() && (1..=2_100_000_000).contains(&serial_code), "invalid Android versionCode");
        let components: Vec<u16> = v.split('.')
            .map(|s| {
                let n: u16 = s.parse().expect("local version components must fit Windows 16-bit version words");
                assert!(s == n.to_string(), "non-canonical local version component");
                n
            }).collect();
        assert!(components.len() == 3, "expected X.Y.Z");
        fixed_version = Some(components.into_iter().chain(std::iter::once(0)).fold(0_u64, |version, n| (version << 16) | u64::from(n)));
        println!("cargo:rustc-env=RC_LOCAL_BUILD_SERIAL={serial}");
        assert!(requested.as_deref().is_none_or(|r| r == v), "RC_BUILD_VERSION disagrees with local-build.properties");
        println!("cargo:rustc-cfg=rc_local_build");
        v.to_owned()
    } else {
        let v = requested.unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap());
        assert!(!v.contains("-local."), "local build version requires RC_DISTRIBUTION=local");
        v
    };
    println!("cargo:rustc-env=RC_UPSTREAM_BASE={}", value("upstream"));
    println!("cargo:rustc-env=RC_APP_VERSION={version}");
    (fixed_version, version)
}
