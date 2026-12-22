#[path = "../../tools/local-build.rs"]
mod local_build;

// Compile one private shim per FFmpeg ABI; the desktop loads a complete triplet at runtime.
fn linux_ffmpeg() {
    println!("cargo:rerun-if-changed=src/linux/ffmpeg.c");
    println!("cargo:rerun-if-changed=src/linux/ffmpeg_dispatch.c");
    println!("cargo:rerun-if-changed=vendor/ffmpeg-headers");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut archive = cc::Build::new();
    for (major, version) in [(58, "4.1"), (59, "5.1"), (60, "6.0"), (61, "7.0")] {
        let prefix = format!("rc_ff{major}_");
        let objects = cc::Build::new()
            .flag("-isystem").flag(format!("vendor/ffmpeg-headers/{version}"))
            .define("RC_FF_PREFIX", prefix.as_str())
            .file("src/linux/ffmpeg.c")
            .compile_intermediates();
        // cc derives the object name from the source path, identical on all four passes.
        let object = out.join(format!("rc_ff{major}.o"));
        std::fs::rename(&objects[0], &object).expect("saving FFmpeg ABI object");
        archive.object(object);
    }
    archive.file("src/linux/ffmpeg_dispatch.c").compile("rc_ffmpeg");
    println!("cargo:rustc-link-lib=dl");
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(win_mac_desktop)");
    println!("cargo:rustc-check-cfg=cfg(linux_desktop)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    if std::env::var_os("CARGO_FEATURE_DESKTOP").is_some() {
        match os.as_str() {
            "linux" => {
                println!("cargo:rustc-cfg=linux_desktop");
                linux_ffmpeg();
            }
            "windows" | "macos" => println!("cargo:rustc-cfg=win_mac_desktop"),
            _ => {}
        }
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let (local_fixed_version, version) = local_build::configure(os == "windows");
    // The icon and version resource are for the Windows exe only.
    if os != "windows" {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    // Id 1: the windows load it by this id (theme::icon).
    if local_fixed_version.is_some() {
        println!("cargo:rerun-if-changed=assets/labremote.ico");
        res.set_icon_with_id("assets/labremote.ico", "1");
        res.set("ProductName", "LabRemote");
        res.set("FileDescription", "LabRemote / 极客远程");
    } else {
        res.set_icon_with_id("assets/icon.ico", "1");
    }
    res.set("ProductVersion", &version);
    res.set("FileVersion", &version);
    if let Some(fixed) = local_fixed_version {
        res.set_version_info(winresource::VersionInfo::FILEVERSION, fixed);
        res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, fixed);
    }
    res.compile().expect("compiling the icon resource");
}
