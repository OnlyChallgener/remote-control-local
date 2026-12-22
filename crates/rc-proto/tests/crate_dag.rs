use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

#[test]
fn workspace_crate_dag_invariants_hold() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("parse cargo metadata json");
    let packages = json["packages"].as_array().expect("packages array");

    // Keep optional and target-specific edges; only build/dev dependencies are exempt.
    let mut graph = BTreeMap::new();
    for pkg in packages {
        let name = pkg["name"].as_str().expect("package name");
        let deps = pkg["dependencies"]
            .as_array()
            .expect("package dependencies")
            .iter()
            .filter(|dep| dep["kind"].is_null())
            .map(|dep| dep["name"].as_str().expect("dependency name"))
            .collect::<Vec<_>>();
        graph.insert(name, deps);
    }

    let rules: &[(&str, &[&str])] = &[
        ("rc-proto", &["iroh", "tokio", "rusty-opus", "noq-proto"]),
        ("rc-audio", &["iroh", "tokio", "noq-proto"]),
        ("rc-node", &["rc-viewer"]),
        ("rc-viewer", &["rc-node"]),
        ("rc-ios", &["rc-android"]),
    ];
    for &(root, forbidden) in rules {
        let mut seen = BTreeSet::new();
        let mut pending = graph[root].clone();
        while let Some(dep) = pending.pop() {
            if !seen.insert(dep) {
                continue;
            }
            assert!(
                !forbidden.contains(&dep),
                "{root} must not depend on {dep}, even through another workspace crate"
            );
            if let Some(next) = graph.get(dep) {
                pending.extend_from_slice(next);
            }
        }
    }
}
