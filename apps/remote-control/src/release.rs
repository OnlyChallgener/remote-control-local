pub const APP_VERSION: &str = env!("RC_APP_VERSION");

// Presentation only. Keep the native window lookup title, service, IPC and data identity unchanged.
#[cfg(win_mac_desktop)]
pub fn display_name() -> &'static str {
    if cfg!(rc_local_build) { crate::i18n::tr("极客远程", "LabRemote") } else { "Remote Control" }
}

#[cfg(any(test, win_mac_desktop))]
pub const GITHUB_URL: &str = "https://github.com/Peteroooooooo/remote-control";

#[cfg(windows)]
pub const MANIFEST: &str = "latest.json";
#[cfg(target_os = "macos")]
pub const MANIFEST: &str = "latest-macos.json";
#[cfg(target_os = "linux")]
pub const MANIFEST: &str = "latest-linux.json";

#[cfg(any(test, win_mac_desktop))]
pub fn manifest_urls() -> Vec<String> {
    manifest_urls_for(MANIFEST)
}

#[cfg(any(test, win_mac_desktop))]
pub fn manifest_urls_for(manifest: &str) -> Vec<String> {
    const CNB_REPO: &str = "peteroooooooo/remote-control";
    let mut urls = Vec::with_capacity(2);
    if !CNB_REPO.is_empty() {
        urls.push(format!("https://cnb.cool/{CNB_REPO}/-/releases/download/latest/{manifest}"));
    }
    urls.push(format!("{GITHUB_URL}/releases/latest/download/{manifest}"));
    urls
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn linux_never_requests_desktop_manifests() {
    let urls = manifest_urls();
    assert!(!urls.is_empty());
    assert!(urls.iter().all(|url| url.ends_with("/latest-linux.json")));
}
