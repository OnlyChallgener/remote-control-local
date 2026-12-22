#[path = "../../tools/local-build.rs"]
mod local_build;
fn main() {
    let _ = local_build::configure(std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android"));
}
