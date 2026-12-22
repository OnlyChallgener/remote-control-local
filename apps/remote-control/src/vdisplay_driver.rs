//! SudoVDA virtual display driver package, silent install, uninstall and probe.
//!
//! Embeds both SudoVDA driver packages directly into the exe
//! so headless/offline Windows hosts can install the driver with zero external
//! downloads or helper binaries (`nefconc.exe` is not needed).

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_DevNode_Status, CM_PROB_FAILED_ADD, CR_SUCCESS, DN_HAS_PROBLEM, DiUninstallDevice,
            DICD_GENERATE_ID, DIF_REGISTERDEVICE, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
            HDEVINFO, INSTALLFLAG_FORCE, SETUP_DI_GET_CLASS_DEVS_FLAGS, SP_DEVICE_INTERFACE_DATA,
            SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SPDRP_HARDWAREID,
            SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW,
            SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
            SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDeviceRegistryPropertyW,
            SetupDiSetDeviceRegistryPropertyW, SetupUninstallOEMInfW, SetupCopyOEMInfW, SPOST_PATH, SP_COPY_NOOVERWRITE,
        },
        Foundation::{CRYPT_E_EXISTS, CRYPT_E_NOT_FOUND, ERROR_FILE_EXISTS, ERROR_INSUFFICIENT_BUFFER,
            ERROR_INVALID_DATA, ERROR_NO_MORE_ITEMS, CloseHandle, FreeLibrary, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND},
        Security::Cryptography::{
            CERT_FIND_SHA1_HASH, CERT_OPEN_STORE_FLAGS, CERT_QUERY_ENCODING_TYPE,
            CERT_STORE_ADD_NEW, CERT_STORE_OPEN_EXISTING_FLAG,
            CERT_STORE_PROV_SYSTEM_W, CERT_SYSTEM_STORE_LOCAL_MACHINE_ID,
            CERT_SYSTEM_STORE_LOCATION_SHIFT, CRYPT_INTEGER_BLOB, CertAddEncodedCertificateToStore,
            CertCloseStore, CertDeleteCertificateFromStore, CertFindCertificateInStore,
            CertFreeCertificateContext, CertOpenStore, HCERTSTORE, CALG_SHA1, CryptHashCertificate, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            LibraryLoader::{GetProcAddress, LoadLibraryW},
        },
    },
    core::{BOOL, GUID, HSTRING, PCWSTR, s, w},
};

use crate::log;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriverVariant {
    V1_10,
    V1_4,
}

struct DriverBundle {
    label: &'static str,
    dll: &'static [u8],
    inf: &'static [u8],
    cat: &'static [u8],
    cer: &'static [u8],
}

impl DriverVariant {
    fn bundle(self) -> DriverBundle {
        macro_rules! bundle {
            ($dir:literal, $label:literal) => {
                DriverBundle {
                    label: $label,
                    dll: include_bytes!(concat!("../assets/sudovda/", $dir, "/SudoVDA.dll")),
                    inf: include_bytes!(concat!("../assets/sudovda/", $dir, "/SudoVDA.inf")),
                    cat: include_bytes!(concat!("../assets/sudovda/", $dir, "/sudovda.cat")),
                    cer: include_bytes!(concat!("../assets/sudovda/", $dir, "/sudovda.cer")),
                }
            };
        }
        match self {
            Self::V1_10 => bundle!("v1_10", "IddCx 1.10"),
            Self::V1_4 => bundle!("v1_4", "IddCx 1.4 SDR"),
        }
    }
}

fn select_variant_for_build(build: u32, has_iddcx: bool) -> Result<DriverVariant> {
    if !has_iddcx {
        bail!("系统缺少 IddCx 框架（IddCx.dll），无法安装虚拟屏驱动");
    }
    match build {
        22631.. => Ok(DriverVariant::V1_10),
        18362.. => Ok(DriverVariant::V1_4),
        _ => bail!("虚拟屏驱动需要 Windows 10 1903 (Build 18362) 及以上；当前 Build {build}"),
    }
}

fn windows_build() -> Result<u32> {
    #[repr(C)]
    struct RtlOsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        service_pack: [u16; 128],
    }
    type GetVersion = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;
    unsafe {
        // ntdll is loaded for the entire lifetime of every Windows process.
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        let lib = GetModuleHandleW(w!("ntdll.dll"))?;
        let proc = GetProcAddress(lib, s!("RtlGetVersion")).context("找不到 ntdll!RtlGetVersion")?;
        let get_version: GetVersion = std::mem::transmute(proc);
        let mut version: RtlOsVersionInfoW = std::mem::zeroed();
        version.size = size_of::<RtlOsVersionInfoW>() as u32;
        let status = get_version(&mut version);
        if status < 0 {
            bail!("无法读取 Windows 版本：RtlGetVersion NTSTATUS {status:#x}");
        }
        Ok(version.build)
    }
}

fn windows_dir() -> Result<PathBuf> {
    std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from).filter(|p| p.is_absolute()).context("无法确定 Windows 系统目录")
}

fn select_driver_variant() -> Result<DriverVariant> {
    let path = windows_dir()?.join(r"System32\drivers\UMDF\IddCx.dll");
    let has_iddcx = match std::fs::metadata(&path) {
        Ok(meta) => meta.is_file(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e).with_context(|| format!("检查 IddCx 框架 {}", path.display())),
    };
    select_variant_for_build(windows_build()?, has_iddcx)
}

pub fn selected_variant_label() -> Result<&'static str> {
    Ok(select_driver_variant()?.bundle().label)
}

pub fn check_install_supported() -> Result<()> {
    if driver_installed() { Ok(()) } else { select_driver_variant().map(|_| ()) }
}

/// Hardware ID of the root-enumerated SudoVDA virtual display adapter.
pub const SUDOVDA_HWID: &str = r"root\sudomaker\sudovda";

/// Display device setup class GUID (`{4D36E968-E325-11CE-BFC1-08002BE10318}`).
const GUID_DEVCLASS_DISPLAY: GUID = GUID::from_values(
    0x4D36_E968,
    0xE325,
    0x11CE,
    [0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18],
);

/// SudoVDA control interface GUID (`{E5BCC234-1E0C-418A-A0D4-EF8B7501414D}`).
pub const GUID_SUDOVDA: GUID = GUID::from_values(
    0xE5BC_C234,
    0x1E0C,
    0x418A,
    [0xA0, 0xD4, 0xEF, 0x8B, 0x75, 0x01, 0x41, 0x4D],
);

/// SHA-1 thumbprint of the embedded `sudovda.cer` (`CN=sudovda@su.mk`).
const SUDOVDA_CERT_SHA1: [u8; 20] = [
    0x3C, 0x91, 0x8F, 0xC7, 0x35, 0x25, 0xAD, 0x8B, 0x15, 0x21, 0xB6, 0xDB, 0x26, 0xB7, 0x1F, 0x69,
    0x42, 0x77, 0xCC, 0x49,
];

const IOCTL_SUDO_VERSION: u32 = (0x22 << 16) | (0x8FF << 2);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SudoVersion {
    pub major: u8,
    pub minor: u8,
    pub incremental: u8,
    pub test_build: u8,
}

pub(crate) struct OwnedHandle(pub(crate) HANDLE);
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct DevInfoList(HDEVINFO);

impl Drop for DevInfoList {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Returns `true` when the current process runs as Administrator or SYSTEM.
pub fn is_elevated() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

/// Opens a read/write handle to the active SudoVDA control interface.
pub(crate) fn open_sudovda_device() -> Result<OwnedHandle> {
    unsafe {
        let dev_info = SetupDiGetClassDevsW(
            Some(&GUID_SUDOVDA),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .context("SetupDiGetClassDevsW(GUID_SUDOVDA)")?;
        let _guard = DevInfoList(dev_info);

        let mut iface = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if SetupDiEnumDeviceInterfaces(dev_info, None, &GUID_SUDOVDA, 0, &mut iface).is_err() {
            bail!("SudoVDA device interface not present");
        }

        let mut required: u32 = 0;
        let _ = SetupDiGetDeviceInterfaceDetailW(dev_info, &iface, None, 0, Some(&mut required), None);
        if required == 0 {
            bail!("SetupDiGetDeviceInterfaceDetailW returned zero size");
        }

        let mut buf = vec![0u8; required as usize];
        let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        SetupDiGetDeviceInterfaceDetailW(dev_info, &iface, Some(detail), required, None, None)
            .context("SetupDiGetDeviceInterfaceDetailW")?;

        let path_ptr = &(*detail).DevicePath as *const u16;
        let handle = CreateFileW(
            PCWSTR(path_ptr),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .context("CreateFileW(SudoVDA)")?;
        Ok(OwnedHandle(handle))
    }
}

/// Probes the installed SudoVDA driver protocol version, or `None` if unavailable.
pub fn driver_version() -> Option<SudoVersion> {
    let dev = open_sudovda_device().ok()?;
    let mut out = SudoVersion::default();
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            dev.0,
            IOCTL_SUDO_VERSION,
            None,
            0,
            Some(&mut out as *mut _ as *mut c_void),
            size_of::<SudoVersion>() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok()
    };
    ok.then_some(out)
}

/// Returns `true` if SudoVDA is installed and answering protocol queries.
pub fn driver_installed() -> bool {
    driver_version().is_some()
}

/// Distinguishes confirmed NotInstalled from an installed/broken driver probe failure.
pub fn driver_probe() -> crate::vdisplay::DriverState {
    if driver_version().is_some() {
        return crate::vdisplay::DriverState::Installed;
    }
    match has_sudovda_devnode() {
        Ok(false) => crate::vdisplay::DriverState::NotInstalled,
        Ok(true) => crate::vdisplay::DriverState::Failed("虚拟屏驱动已安装但接口未响应".into()),
        Err(e) => crate::vdisplay::DriverState::Failed(format!("检测虚拟屏驱动状态失败: {e:#}")),
    }
}

/// Silently installs the embedded SudoVDA driver using pure Win32 APIs.
///
/// Idempotent: if SudoVDA is already installed and responding (e.g. from Apollo),
/// returns `Ok(())` immediately without modifying it.
pub fn install_driver() -> Result<()> {
    if let Some(ver) = driver_version() {
        log!(
            "vdisplay-driver: SudoVDA already active ({}.{}.{}.{})",
            ver.major,
            ver.minor,
            ver.incremental,
            ver.test_build
        );
        return Ok(());
    }
    let bundle = select_driver_variant()?.bundle();
    if !is_elevated() {
        bail!("安装虚拟屏驱动需要管理员权限（请用管理员身份运行，或先安装后台服务）");
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let temp_dir = std::env::temp_dir().join(format!(
        "rc-sudovda-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&temp_dir)
        .with_context(|| format!("create temp dir {}", temp_dir.display()))?;
    let _cleanup = TempDirGuard(temp_dir.clone());

    let inf_path = temp_dir.join("SudoVDA.inf");
    for (name, bytes) in [
        ("SudoVDA.dll", bundle.dll), ("SudoVDA.inf", bundle.inf),
        ("sudovda.cat", bundle.cat), ("sudovda.cer", bundle.cer),
    ] {
        std::fs::write(temp_dir.join(name), bytes).with_context(|| format!("write {name}"))?;
    }
    let sha1 = cert_sha1(bundle.cer)?;
    let removed = remove_sudovda_devnodes(true)?;
    if has_sudovda_devnode()? {
        bail!("SudoVDA 设备仍存在但接口未响应；请检查设备状态或关闭占用程序后重试，必要时手动卸载");
    }
    if removed != 0 {
        uninstall_sudovda_oem_infs()?;
    }

    // Keep the SetupAPI element for precisely the node registered by this call.
    let (node, data) = create_root_devnode()?;
    let mut imported_root = false;
    let mut imported_publisher = false;
    let mut new_inf = None;
    let result = (|| -> Result<()> {
        imported_root = import_cert_to_store("Root", bundle.cer, &sha1)?;
        imported_publisher = import_cert_to_store("TrustedPublisher", bundle.cer, &sha1)?;
        new_inf = stage_driver_inf(&inf_path)?;
        log!("vdisplay-driver: installing {} from {}", bundle.label, inf_path.display());
        update_driver_for_pnp(&inf_path)?;

        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if let Some(ver) = driver_version() {
                log!("vdisplay-driver: SudoVDA installed and ready ({ver:?})");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("驱动已注册但虚拟屏接口未就绪，请检查设备管理器中的 SudoVDA 设备状态")
    })();
    let Err(err) = result else { return Ok(()) };
    let mut failures = Vec::new();
    if let Err(e) = remove_node(node.0, &data) {
        failures.push(format!("移除新设备: {e:#}"));
    } else if let Some(name) = new_inf {
        match has_sudovda_devnode() {
            Ok(false) => if let Err(e) = uninstall_oem_inf(&name) { failures.push(format!("{e:#}")); },
            Ok(true) => { log!("vdisplay-driver: preserving {name}; another device exists"); }
            Err(e) => failures.push(format!("检查剩余设备: {e:#}")),
        }
    }
    for (store, added) in [("TrustedPublisher", imported_publisher), ("Root", imported_root)] {
        if added && let Err(e) = delete_cert_from_store(store, &sha1) {
            failures.push(format!("删除 {store} 新证书: {e:#}"));
        }
    }
    if !failures.is_empty() {
        bail!("{err:#}；部分回滚未完成：{}", failures.join("；"));
    }
    Err(err)
}

/// Uninstalls the SudoVDA device node, OEM driver package and certificate.
///
/// Callers must close all active virtual displays before calling this.
pub fn uninstall_driver() -> Result<()> {
    if !is_elevated() {
        bail!("卸载虚拟屏驱动需要管理员权限（请用管理员身份运行，或通过后台服务卸载）");
    }

    let removed_nodes = remove_sudovda_devnodes(false)?;
    log!("vdisplay-driver: removed {removed_nodes} device node(s)");
    if has_sudovda_devnode()? {
        bail!("仍有 SudoVDA 设备，已保留驱动包和证书。请检查设备状态后重试");
    }
    let removed_infs = uninstall_sudovda_oem_infs()?;
    log!("vdisplay-driver: removed {removed_infs} OEM driver package(s)");

    let mut hashes = vec![SUDOVDA_CERT_SHA1];
    for variant in [DriverVariant::V1_10, DriverVariant::V1_4] {
        hashes.push(cert_sha1(variant.bundle().cer)?);
    }
    hashes.sort_unstable();
    hashes.dedup();
    for hash in hashes {
        for store in ["TrustedPublisher", "Root"] {
            while delete_cert_from_store(store, &hash)? {}
        }
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !driver_installed() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    if driver_installed() {
        bail!("虚拟屏驱动接口仍在运行，可能被其他程序占用，请关闭后重试");
    }
    log!("vdisplay-driver: SudoVDA uninstalled");
    Ok(())
}

fn cert_sha1(bytes: &[u8]) -> Result<[u8; 20]> {
    let mut hash = [0; 20];
    let mut len = hash.len() as u32;
    unsafe {
        CryptHashCertificate(None, CALG_SHA1, 0, bytes, Some(hash.as_mut_ptr()), &mut len)
            .context("CryptHashCertificate(SHA-1)")?;
    }
    anyhow::ensure!(len == 20, "unexpected SHA-1 length: {len}");
    Ok(hash)
}

struct CertStore(HCERTSTORE);

impl Drop for CertStore {
    fn drop(&mut self) {
        unsafe { let _ = CertCloseStore(Some(self.0), 0); }
    }
}

fn open_lm_cert_store(name: &str) -> Result<CertStore> {
    let wname = HSTRING::from(name);
    let flags = CERT_OPEN_STORE_FLAGS(
        (CERT_SYSTEM_STORE_LOCAL_MACHINE_ID << CERT_SYSTEM_STORE_LOCATION_SHIFT)
            | CERT_STORE_OPEN_EXISTING_FLAG.0,
    );
    unsafe {
        CertOpenStore(CERT_STORE_PROV_SYSTEM_W, CERT_QUERY_ENCODING_TYPE(0), None, flags,
            Some(wname.as_ptr() as *const c_void))
            .map(CertStore).with_context(|| format!("CertOpenStore(LocalMachine\\{name})"))
    }
}

fn find_cert(store: &CertStore, sha1: &[u8; 20])
    -> Result<Option<*const windows::Win32::Security::Cryptography::CERT_CONTEXT>> {
    let mut hash = *sha1;
    let blob = CRYPT_INTEGER_BLOB { cbData: hash.len() as u32, pbData: hash.as_mut_ptr() };
    let ctx = unsafe {
        CertFindCertificateInStore(store.0, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, 0,
            CERT_FIND_SHA1_HASH, Some(&blob as *const _ as *const c_void), None)
    };
    if !ctx.is_null() { return Ok(Some(ctx)); }
    let err = windows::core::Error::from_thread();
    if err.code() == CRYPT_E_NOT_FOUND { Ok(None) } else { Err(err).context("CertFindCertificateInStore") }
}

fn contains_cert(store: &CertStore, sha1: &[u8; 20]) -> Result<bool> {
    let Some(ctx) = find_cert(store, sha1)? else { return Ok(false) };
    unsafe { CertFreeCertificateContext(Some(ctx)).ok()?; }
    Ok(true)
}

/// True only if this call inserted the certificate; never replace a pre-existing entry.
fn import_cert_to_store(name: &str, bytes: &[u8], sha1: &[u8; 20]) -> Result<bool> {
    let store = open_lm_cert_store(name)?;
    if contains_cert(&store, sha1)? { return Ok(false); }
    let result = unsafe {
        CertAddEncodedCertificateToStore(Some(store.0), X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            bytes, CERT_STORE_ADD_NEW, None)
    };
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.code() == CRYPT_E_EXISTS && contains_cert(&store, sha1)? => Ok(false),
        Err(e) => Err(e).with_context(|| format!("CertAddEncodedCertificateToStore({name})")),
    }
}

fn delete_cert_from_store(name: &str, sha1: &[u8; 20]) -> Result<bool> {
    let store = open_lm_cert_store(name)?;
    if let Some(ctx) = find_cert(&store, sha1)? {
        // CertDeleteCertificateFromStore consumes the context even on failure.
        unsafe { CertDeleteCertificateFromStore(ctx) }.with_context(|| format!("删除 {name} 证书"))?;
        return Ok(true);
    }
    Ok(false)
}

fn is_sudovda_hwid(id: &str) -> bool {
    id.eq_ignore_ascii_case(SUDOVDA_HWID) || id.eq_ignore_ascii_case("SudoVDA")
}

fn matches_device(dev_info: HDEVINFO, data: &SP_DEVINFO_DATA) -> Result<bool> {
    use windows::Win32::System::Registry::REG_MULTI_SZ;
    let mut size = 0;
    let mut kind = 0;
    unsafe {
        match SetupDiGetDeviceRegistryPropertyW(dev_info, data, SPDRP_HARDWAREID, None, None, Some(&mut size)) {
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => (),
            Err(e) if e.code() == ERROR_INVALID_DATA.to_hresult() => return Ok(false),
            Err(e) => return Err(e).context("读取显示设备硬件 ID 长度"),
            Ok(()) => return Ok(false),
        }
        let mut bytes = vec![0; size as usize];
        SetupDiGetDeviceRegistryPropertyW(dev_info, data, SPDRP_HARDWAREID, Some(&mut kind),
            Some(&mut bytes), Some(&mut size)).context("读取显示设备硬件 ID")?;
        anyhow::ensure!(kind == REG_MULTI_SZ.0 && size >= 4 && size % 2 == 0
            && size as usize <= bytes.len(), "无效的显示设备硬件 ID 属性");
        let words: Vec<_> = bytes[..size as usize].chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        anyhow::ensure!(words.ends_with(&[0, 0]), "显示设备硬件 ID 未正确终止");
        Ok(words.split(|&c| c == 0).any(|id| is_sudovda_hwid(&String::from_utf16_lossy(id))))
    }
}

fn sudovda_devnodes() -> Result<(DevInfoList, Vec<SP_DEVINFO_DATA>)> {
    unsafe {
        let set = DevInfoList(SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), PCWSTR::null(), None,
            SETUP_DI_GET_CLASS_DEVS_FLAGS(0)).context("SetupDiGetClassDevsW(Display)")?);
        let mut nodes = Vec::new();
        for idx in 0.. {
            let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            match SetupDiEnumDeviceInfo(set.0, idx, &mut data) {
                Ok(()) => if matches_device(set.0, &data)? { nodes.push(data); },
                Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
                Err(e) => return Err(e).context("SetupDiEnumDeviceInfo(Display)"),
            }
        }
        Ok((set, nodes))
    }
}

fn has_sudovda_devnode() -> Result<bool> {
    Ok(!sudovda_devnodes()?.1.is_empty())
}

fn create_root_devnode() -> Result<(DevInfoList, SP_DEVINFO_DATA)> {
    unsafe {
        let dev_info = SetupDiCreateDeviceInfoList(Some(&GUID_DEVCLASS_DISPLAY), None)
            .context("SetupDiCreateDeviceInfoList")?;
        let guard = DevInfoList(dev_info);

        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        SetupDiCreateDeviceInfoW(
            dev_info,
            w!("Display"),
            &GUID_DEVCLASS_DISPLAY,
            PCWSTR::null(),
            None,
            DICD_GENERATE_ID,
            Some(&mut dev_data),
        )
        .context("SetupDiCreateDeviceInfoW")?;

        // REG_MULTI_SZ: hardware id followed by two NUL UTF-16 code units.
        let hwid_u16: Vec<u16> = SUDOVDA_HWID.encode_utf16().chain([0, 0]).collect();
        let hwid_bytes: Vec<u8> = hwid_u16.iter().flat_map(|w| w.to_le_bytes()).collect();
        SetupDiSetDeviceRegistryPropertyW(
            dev_info,
            &mut dev_data,
            SPDRP_HARDWAREID,
            Some(&hwid_bytes),
        )
        .context("SetupDiSetDeviceRegistryPropertyW(SPDRP_HARDWAREID)")?;

        SetupDiCallClassInstaller(DIF_REGISTERDEVICE, dev_info, Some(&dev_data))
            .context("SetupDiCallClassInstaller(DIF_REGISTERDEVICE)")?;
        Ok((guard, dev_data))
    }
}

fn update_driver_for_pnp(inf_path: &Path) -> Result<()> {
    type UpdateFn = unsafe extern "system" fn(
        HWND,
        PCWSTR,
        PCWSTR,
        u32,
        *mut BOOL,
    ) -> BOOL;

    let hwid_w = HSTRING::from(SUDOVDA_HWID);
    let inf_w = HSTRING::from(inf_path.as_os_str());
    unsafe {
        let lib = LoadLibraryW(w!("newdev.dll")).context("LoadLibraryW(newdev.dll)")?;
        let proc = GetProcAddress(lib, s!("UpdateDriverForPlugAndPlayDevicesW"));
        let res = match proc {
            Some(f) => {
                let func: UpdateFn = std::mem::transmute(f);
                let mut reboot = BOOL(0);
                let ok = func(
                    HWND::default(),
                    PCWSTR(hwid_w.as_ptr()),
                    PCWSTR(inf_w.as_ptr()),
                    INSTALLFLAG_FORCE.0,
                    &mut reboot,
                );
                if ok.as_bool() {
                    Ok(())
                } else {
                    Err(anyhow!(
                        "UpdateDriverForPlugAndPlayDevicesW failed: {}",
                        windows::core::Error::from_thread()
                    ))
                }
            }
            None => Err(anyhow!("UpdateDriverForPlugAndPlayDevicesW not found in newdev.dll")),
        };
        let _ = FreeLibrary(lib);
        res
    }
}

fn remove_node(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Result<()> {
    let mut reboot = BOOL(0);
    unsafe { DiUninstallDevice(HWND::default(), set, data, 0, Some(&mut reboot)) }
        .context("DiUninstallDevice(SudoVDA)")?;
    anyhow::ensure!(!reboot.as_bool(), "移除 SudoVDA 设备需要重启，请重启后重试");
    Ok(())
}

fn is_code31(status: windows::Win32::Devices::DeviceAndDriverInstallation::CM_DEVNODE_STATUS_FLAGS,
    problem: windows::Win32::Devices::DeviceAndDriverInstallation::CM_PROB) -> bool {
    status.contains(DN_HAS_PROBLEM) && problem == CM_PROB_FAILED_ADD
}

fn remove_sudovda_devnodes(code31_only: bool) -> Result<usize> {
    let (set, nodes) = sudovda_devnodes()?;
    let mut removed = 0;
    for node in &nodes {
        if code31_only {
            let (mut status, mut problem) = (Default::default(), Default::default());
            let cr = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node.DevInst, 0) };
            anyhow::ensure!(cr == CR_SUCCESS, "无法确定 SudoVDA 设备状态（CONFIGRET {}），保留设备", cr.0);
            if !is_code31(status, problem) { continue; }
        }
        remove_node(set.0, node)?;
        removed += 1;
    }
    Ok(removed)
}

fn inf_matches_sudovda(bytes: &[u8]) -> bool {
    // Only a model line in a manufacturer-declared section identifies a device.
    // In particular, a comment, string, or AddReg entry isn't a hardware ID.
    let utf16 = bytes.strip_prefix(&[0xff, 0xfe])
        .or_else(|| (bytes.get(1) == Some(&0)).then_some(bytes));
    let text = if let Some(le) = utf16 {
        if le.len() % 2 != 0 { return false; }
        String::from_utf16_lossy(&le.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]])).collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }.to_ascii_lowercase();
    let lines = || text.trim_start_matches('\u{feff}').lines()
        .map(|l| l.split(';').next().unwrap_or_default().trim());
    let mut section = "";
    let mut models = Vec::new();
    for line in lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = name.trim();
        } else if section == "manufacturer" && let Some((_, rhs)) = line.split_once('=') {
            let mut fields = rhs.split(',').map(|s| s.trim().trim_matches('"'));
            let base = fields.next().unwrap_or_default();
            if !base.is_empty() {
                models.push(base.to_owned());
                models.extend(fields.filter(|d| !d.is_empty()).map(|d| format!("{base}.{d}")));
            }
        }
    }
    let mut in_models = false;
    for line in lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_models = models.iter().any(|s| s == name.trim());
        } else if in_models && let Some((_, rhs)) = line.split_once('=')
            && rhs.split(',').nth(1).is_some_and(|id| is_sudovda_hwid(id.trim().trim_matches('"'))) {
            return true;
        }
    }
    false
}

fn is_oem_inf_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.strip_prefix("oem").and_then(|s| s.strip_suffix(".inf"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

// NOOVERWRITE distinguishes an existing package (same INF and catalog) from one we own.
fn stage_driver_inf(path: &Path) -> Result<Option<String>> {
    let mut dest = [0u16; 32768];
    let result = unsafe {
        SetupCopyOEMInfW(&HSTRING::from(path.as_os_str()), PCWSTR::null(), SPOST_PATH,
            SP_COPY_NOOVERWRITE, Some(&mut dest), None, None)
    };
    match result {
        Err(e) if e.code() == ERROR_FILE_EXISTS.to_hresult() => Ok(None),
        Err(e) => Err(e).context("SetupCopyOEMInfW(SudoVDA)"),
        Ok(()) => {
            let end = dest.iter().position(|&c| c == 0).context("无效的 OEM INF 路径")?;
            let published = String::from_utf16(&dest[..end])?;
            let name = Path::new(&published).file_name().and_then(|n| n.to_str())
                .filter(|n| is_oem_inf_name(n)).context("无法识别新安装的 OEM INF 名称")?;
            Ok(Some(name.to_owned()))
        }
    }
}

fn uninstall_oem_inf(name: &str) -> Result<()> {
    // Do not force removal of a package in use by another device.
    unsafe { SetupUninstallOEMInfW(&HSTRING::from(name), 0, None).ok() }
        .with_context(|| format!("SetupUninstallOEMInfW({name})"))
}

fn uninstall_sudovda_oem_infs() -> Result<usize> {
    // Identify OEM packages from the real system INF directory, not an inherited
    // environment path: SetupUninstallOEMInfW acts on a system-wide basename.
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut dir = [0u16; 32768];
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut dir)) } as usize;
    if len == 0 { return Err(windows::core::Error::from_thread()).context("GetSystemWindowsDirectoryW"); }
    anyhow::ensure!(len < dir.len(), "Windows 系统目录路径过长");
    let inf_dir = PathBuf::from(std::ffi::OsString::from_wide(&dir[..len])).join("INF");
    let mut removed = 0;
    for entry in std::fs::read_dir(inf_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| is_oem_inf_name(name)) else { continue };
        if inf_matches_sudovda(&std::fs::read(entry.path()).with_context(|| format!("读取 {name}"))?) {
            uninstall_oem_inf(name)?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_build_boundaries_and_missing_framework() {
        use DriverVariant::*;
        for (build, expected) in [(17763, None), (18361, None), (18362, Some(V1_4)),
            (19044, Some(V1_4)), (19045, Some(V1_4)), (20348, Some(V1_4)), (22000, Some(V1_4)),
            (22621, Some(V1_4)), (22630, Some(V1_4)), (22631, Some(V1_10)), (26100, Some(V1_10))] {
            assert_eq!(select_variant_for_build(build, true).ok(), expected);
            assert!(select_variant_for_build(build, false).unwrap_err().to_string().contains("缺少 IddCx"));
        }
        assert!(select_variant_for_build(17763, true).unwrap_err().to_string().contains("18362"));
    }

    #[test]
    fn exact_hardware_ids_and_inf_models() {
        for id in [r"Root\SudoMaker\SudoVDA", "suDovDa"] {
            assert!(is_sudovda_hwid(id));
            assert!(inf_matches_sudovda(format!("[Manufacturer]\n%M%=Standard,NTamd64\n[Standard.NTamd64]\n%Device%=Install,{id}").as_bytes()));
        }
        for id in ["", "SudoVDA2", r"PCI\SudoVDA", r"root\sudomaker\sudovdaa"] {
            assert!(!is_sudovda_hwid(id));
        }
        assert!(!inf_matches_sudovda(b"[Manufacturer]\n%M%=Models\n[Models]\n; Dev=Install,SudoVDA\n%Dev%=Install,SudoVDA2\n[Other]\nX=Y,SudoVDA"));
    }

    #[test]
    fn code31_requires_both_flag_and_exact_problem() {
        use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_PROB, DN_STARTED};
        assert!(is_code31(DN_HAS_PROBLEM | DN_STARTED, CM_PROB_FAILED_ADD));
        assert!(!is_code31(DN_STARTED, CM_PROB_FAILED_ADD));
        assert!(!is_code31(DN_HAS_PROBLEM, CM_PROB(28)));
        assert!(!is_code31(Default::default(), CM_PROB(0)));
    }

    #[test]
    fn system_build_is_available_through_ntdll() {
        assert!(windows_build().unwrap() > 0);
    }

    #[test]
    fn embedded_driver_files_are_non_empty() {
        for variant in [DriverVariant::V1_10, DriverVariant::V1_4] {
            let bundle = variant.bundle();
            assert!(bundle.dll.len() > 10_000);
            assert!(bundle.inf.len() > 500);
            assert!(bundle.cat.len() > 500);
            assert!(bundle.cer.len() > 200);
            assert!(inf_matches_sudovda(bundle.inf));
        }
    }

    #[test]
    fn embedded_cert_sha1_matches_constant() {
        let v1_10_sha1 = cert_sha1(DriverVariant::V1_10.bundle().cer).unwrap();
        let v1_4_sha1 = cert_sha1(DriverVariant::V1_4.bundle().cer).unwrap();
        assert_eq!(v1_10_sha1, SUDOVDA_CERT_SHA1);
        assert_ne!(v1_4_sha1, v1_10_sha1, "v1_4 bundle must not be a placeholder copy of v1_10");
        assert_ne!(DriverVariant::V1_4.bundle().dll, DriverVariant::V1_10.bundle().dll);
    }
}
