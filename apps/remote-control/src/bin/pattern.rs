//! `pattern`: a VSync-locked D3D11 test pattern for latency measurements
//! (Windows only; see `pattern/win.rs`).

#[cfg(windows)]
#[path = "pattern/win.rs"]
mod win;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    win::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("pattern: the test pattern needs Windows (Direct3D 11)");
    std::process::exit(1);
}
