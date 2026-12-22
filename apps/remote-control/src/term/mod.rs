//! The remote terminal: an interactive shell, one-shot commands and file
//! copies on a computer this one may control, on a connection of its own
//! (ALPN `rc/term/1`). Who may is decided as for a desktop session
//! (`node::admit`); the processes are in `term_proc`.
//!
//! One stream each way of frames `[kind u8][length u32 BE][payload]`. The
//! client opens with `OPEN`; the host may answer `WAITING` (asking its user),
//! then `READY`, or closes the connection with a `net::CLOSE_*` code.

mod cli;
mod client;
mod host;
mod protocol;
mod shell;
#[cfg(any(test, win_mac_desktop))]
mod skill;

pub use cli::{CP_HELP, CpCliOpts, EXEC_HELP, ExecCliOpts, cp_with_opts, exec_with_opts};
#[cfg(win_mac_desktop)]
pub use cli::{shot, ui, windows};
#[cfg(win_mac_desktop)]
pub use skill::{
    SkillState, SkillStates, SkillTarget, install_skill, install_skill_target, render_skill,
    skill_states, uninstall_skill_target, update_installed_skills,
};
pub use client::devices;
pub use host::{ServeOutcome, serve};
pub use protocol::{ALPN, ERROR, OPEN, Open, ShellKind, WAITING, What, encode_hex_32, frame, read_frame, read_frame_io, write_frame, write_frame_io};
#[cfg(test)]
pub use cli::truncate_output;
#[cfg(test)]
pub use protocol::{
    FLAG_DETACH, FLAG_ELEVATED, FLAG_SCRIPT_STDIN, Frame, decode_hex_32, glob_match,
    matches_exclude, recv_tree_limited, send_tree_filtered,
};
#[cfg(all(test, windows))]
pub use protocol::{
    EXIT, EXIT_TIMEOUT, Fields, INPUT_END, OUTPUT, READY, READY_V2, SCRIPT, SCRIPT_END, STDERR,
    TIMEOUT,
};
pub use shell::shell;
#[cfg(win_mac_desktop)]
pub use shell::{open_for_session, open_window, set_session};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::i18n::tr;
    use crate::term_proc::{self, Pty};
    use cli::remote_side;
    use skill::{
        SkillState, SkillTarget, install_skill_in, install_skill_target_in, skill_states_in,
        uninstall_skill_in, uninstall_skill_target_in, update_installed_skills_in,
    };
    use protocol::dest;

    #[test]
    fn shell_kind_aliases() {
        for (kind, wire, names) in [
            (ShellKind::Pwsh, 0, &["pwsh", "powershell", "ps", "default", "zsh"][..]),
            (ShellKind::Cmd, 1, &["cmd", "sh", " SH "][..]),
            (ShellKind::Wsl, 2, &["wsl", "bash"][..]),
        ] {
            assert_eq!(kind.to_u8(), wire);
            assert_eq!(ShellKind::from_u8(wire).unwrap(), kind);
            assert_eq!(kind.as_str(), names[0]);
            for name in names {
                assert_eq!(ShellKind::parse(name).unwrap(), kind, "{name}");
            }
        }
        assert!(ShellKind::parse("fish").is_err());
        assert!(ShellKind::parse(" ").is_err());
        assert!(ShellKind::from_u8(3).is_err());
    }

    #[test]
    fn open_round_trips() {
        let mut o = Open::basic(What::Exec, "dir 你好".into(), r"D:\a".into());
        o.proof = "rcd1x".into();
        o.cols = 80;
        o.rows = 25;
        assert!(!o.has_ext());
        assert_eq!(Open::decode(&o.encode()).unwrap(), o);

        // Extended v2 Open round-trip.
        let mut o2 = o.clone();
        o2.flags = FLAG_SCRIPT_STDIN | FLAG_DETACH | FLAG_ELEVATED;
        o2.shell = term_proc::ShellKind::Wsl;
        o2.timeout_ms = 45_000;
        o2.max_bytes = 123_456_789;
        o2.excludes = vec![".git".into(), "target".into(), "*.log".into()];
        assert!(o2.has_ext());
        assert!(o2.requires_v2());
        assert_eq!(Open::decode(&o2.encode()).unwrap(), o2);

        assert_eq!(remote_side(r"laptop:D:\x"), Some(("laptop", r"D:\x")));
        assert_eq!(remote_side(r"C:\x"), None);
        assert_eq!(dest(Path::new("T"), true, "a/b").unwrap(), Path::new("T").join("a").join("b"));
        assert_eq!(dest(Path::new("T"), false, "a/b").unwrap(), Path::new("T").join("b"));
        assert!(dest(Path::new("T"), true, "a/../x").is_err());
    }

    #[test]
    fn glob_and_exclude_matching() {
        assert!(glob_match("*.log", "app.LOG"));
        assert!(glob_match("foo?bar", "fooXbar"));
        assert!(!glob_match("*.log", "app.txt"));
        let pats = vec![".git".into(), "target".into(), "*.tmp".into(), "dist/cache".into()];
        assert!(matches_exclude("proj/.git", ".git", &pats));
        assert!(matches_exclude("proj/target/debug/a.exe", "a.exe", &pats));
        assert!(matches_exclude("proj/foo.TMP", "foo.TMP", &pats));
        assert!(matches_exclude("proj/dist/cache", "cache", &pats));
        assert!(!matches_exclude("proj/src/main.rs", "main.rs", &pats));
    }

    #[test]
    fn truncate_output_preserves_utf8_boundaries() {
        let s = "你好世界-".repeat(200);
        let (out, truncated) = truncate_output(s.as_bytes(), 120);
        assert!(truncated);
        let text = std::str::from_utf8(&out).expect("valid UTF-8 after truncation");
        assert!(text.contains("[... truncated "));
        assert!(text.starts_with("你好"));
        assert!(text.ends_with("世界-"));

        let (same, trunc2) = truncate_output(b"short", 100);
        assert!(!trunc2);
        assert_eq!(same, b"short");
    }

    #[test]
    fn send_recv_tree_with_exclude_and_max_size() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("rc-cp-test-{}-{nanos}", std::process::id()));
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("keep")).unwrap();
        std::fs::create_dir_all(src.join("target")).unwrap();
        std::fs::write(src.join("keep/a.txt"), b"hello").unwrap();
        std::fs::write(src.join("keep/b.log"), b"ignored").unwrap();
        std::fs::write(src.join("target/big.bin"), vec![0u8; 4096]).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(64);
        let src_c = src.clone();
        let excludes = vec!["target".into(), "*.log".into()];
        let h = std::thread::spawn(move || send_tree_filtered(&src_c, &tx, &excludes, 1024));
        let (files, bytes) = recv_tree_limited(&dst, &mut rx, 1024).unwrap();
        h.join().unwrap().unwrap();
        assert_eq!(files, 1);
        assert_eq!(bytes, 5);
        assert!(dst.join("src/keep/a.txt").is_file());
        assert!(!dst.join("src/keep/b.log").exists());
        assert!(!dst.join("src/target").exists());

        // Exceeding max_bytes fails cleanly.
        let (tx2, _rx2) = tokio::sync::mpsc::channel::<Frame>(64);
        assert!(send_tree_filtered(&src, &tx2, &[], 100).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hex_32_round_trip() {
        let mut raw = [0u8; 32];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = (i * 7 + 3) as u8;
        }
        let h = encode_hex_32(&raw);
        assert_eq!(h.len(), 64);
        assert_eq!(decode_hex_32(&h), Some(raw));
        assert_eq!(decode_hex_32("bad"), None);
    }

    #[test]
    fn skill_state_transitions() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let home = std::env::temp_dir().join(format!("rc-skill-test-{}-{nanos}", std::process::id()));
        let exe_a = Path::new(r"C:\a\remote-control.exe");
        let exe_b = Path::new(r"C:\b\remote-control.exe");

        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(skill_states_in(&home, exe_a).aggregate(), SkillState::NotInstalled);

        // Installing only Claude Code keeps Agents untouched and reports Installed overall.
        assert_eq!(install_skill_target_in(&home, exe_a, SkillTarget::Claude).unwrap(), "~/.claude/skills");
        let s = skill_states_in(&home, exe_a);
        assert_eq!(s.claude, SkillState::Installed);
        assert_eq!(s.agents, SkillState::NotInstalled);
        assert_eq!(s.aggregate(), SkillState::Installed);

        // Updating installed targets only updates Claude Code and does not create .agents.
        assert_eq!(skill_states_in(&home, exe_b).aggregate(), SkillState::Outdated);
        assert_eq!(update_installed_skills_in(&home, exe_b).unwrap(), "~/.claude/skills");
        let s = skill_states_in(&home, exe_b);
        assert_eq!(s.claude, SkillState::Installed);
        assert_eq!(s.agents, SkillState::NotInstalled);

        // Full install writes both targets.
        let where_msg = install_skill_in(&home, exe_a).unwrap();
        assert_eq!(where_msg, format!("~/.claude/skills{}~/.agents/skills", tr(" 和 ", " and ")));
        let s = skill_states_in(&home, exe_a);
        assert_eq!(s.claude, SkillState::Installed);
        assert_eq!(s.agents, SkillState::Installed);
        assert_eq!(s.aggregate(), SkillState::Installed);
        assert_eq!(skill_states_in(&home, exe_b).aggregate(), SkillState::Outdated);

        // Uninstalling a single target leaves the other Installed.
        uninstall_skill_target_in(&home, SkillTarget::Claude).unwrap();
        let s = skill_states_in(&home, exe_a);
        assert_eq!(s.claude, SkillState::NotInstalled);
        assert_eq!(s.agents, SkillState::Installed);
        assert_eq!(s.aggregate(), SkillState::Installed);

        uninstall_skill_in(&home).unwrap();
        assert_eq!(skill_states_in(&home, exe_a).aggregate(), SkillState::NotInstalled);
        uninstall_skill_in(&home).unwrap();

        let _ = std::fs::remove_dir_all(&home);
    }

    /// A real shell over the network: `RC_EXE` (this program), `RC_SHELL_ID` (a host that lets this computer in).
    #[test]
    #[ignore]
    fn shell_through_a_pty() {
        use std::io::{Read, Write};
        let (exe, id) = (std::env::var("RC_EXE").unwrap(), std::env::var("RC_SHELL_ID").unwrap());
        let (pty, io) = Pty::spawn_with(false, Some(&format!("\"{exe}\" shell {id}")), 100, 30).unwrap();
        let mut output = io.output;
        let reader = std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = output.read_to_end(&mut all);
            String::from_utf8_lossy(&all).into_owned()
        });
        let mut input = io.input;
        std::thread::sleep(std::time::Duration::from_secs(4));
        input.write_all("Write-Output ('x'+'yz'+'你好'); $Host.UI.RawUI.WindowSize.Width\r".as_bytes()).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        input.write_all(b"exit 4\r").unwrap();
        let code = pty.wait();
        let text = reader.join().unwrap();
        println!("{text}");
        assert!(text.contains("xyz你好"));
        assert!(text.contains("100"));
        assert_eq!(code, 4);
    }
}
