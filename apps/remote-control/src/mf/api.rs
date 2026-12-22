//! Optional mfplat exports. The process owns the System32 module for as long as
//! any MFT, sample, or worker may use it; failures keep no module reference.
use std::{ffi::c_void, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::{FARPROC, FreeLibrary, GetLastError},
        Media::MediaFoundation::{MF_VERSION, MFSTARTUP_NOSOCKET, MFT_REGISTER_TYPE_INFO},
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{BOOL, GUID, HRESULT, PCSTR, PCWSTR, s, w},
};

type Com = *mut c_void;
type Factory = unsafe extern "system" fn(*mut Com) -> HRESULT;
type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;

pub(super) struct MfApi {
    pub attributes: unsafe extern "system" fn(*mut Com, u32) -> HRESULT,
    pub device_manager: unsafe extern "system" fn(*mut u32, *mut Com) -> HRESULT,
    pub surface_buffer: unsafe extern "system" fn(*const GUID, Com, u32, BOOL, *mut Com) -> HRESULT,
    pub memory_buffer: unsafe extern "system" fn(u32, *mut Com) -> HRESULT,
    pub sample: Factory,
    pub media_type: Factory,
    pub enum_mfts: unsafe extern "system" fn(GUID, u32, *const MFT_REGISTER_TYPE_INFO,
        *const MFT_REGISTER_TYPE_INFO, Com, *mut *mut Com, *mut u32) -> HRESULT,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MfInitError {
    Load(HRESULT),
    Export(&'static str, u32),
    Startup(HRESULT),
}

impl MfInitError {
    pub(crate) fn host_reason(self) -> &'static str {
        match self {
            Self::Load(_) => "Host cannot load Windows Media Foundation (mfplat.dll); check the media feature and restart the host app.",
            Self::Export(..) => "Host Media Foundation is missing a required function; repair the media feature and restart the host app.",
            Self::Startup(_) => "Host Media Foundation failed to start; check the host log and restart the host app.",
        }
    }
}

impl std::fmt::Display for MfInitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(hr) => write!(f, "Cannot load Windows Media Foundation (mfplat.dll, {hr:?}); check the media feature and restart this app."),
            Self::Export(name, code) => write!(f, "Media Foundation lacks {name} (Win32 {code}); repair the media feature and restart this app."),
            Self::Startup(hr) => write!(f, "MFStartup failed ({hr:?}); check the media component and restart this app."),
        }
    }
}
impl std::error::Error for MfInitError {}

type Cache = OnceLock<Result<MfApi, MfInitError>>;

impl MfApi {
    pub(super) fn get() -> Result<&'static Self, MfInitError> {
        static API: Cache = OnceLock::new();
        Self::cached(&API, || Self::load(w!("mfplat.dll")))
    }

    fn cached(cache: &Cache, load: impl FnOnce() -> Result<Self, MfInitError>) -> Result<&Self, MfInitError> {
        cache.get_or_init(load).as_ref().map_err(|&e| e)
    }

    fn load(dll: PCWSTR) -> Result<Self, MfInitError> {
        let lib = unsafe { LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|e| MfInitError::Load(e.code()))?;
        let api = unsafe { Self::start_with(|name| GetProcAddress(lib, name)) };
        if api.is_err() { unsafe { let _ = FreeLibrary(lib); } }
        api
    }

    // Each address must match its named Windows ABI and remain valid on success.
    unsafe fn start_with(resolve: impl Fn(PCSTR) -> FARPROC) -> Result<Self, MfInitError> {
        macro_rules! export {
            ($name:literal) => {
                unsafe { std::mem::transmute(resolve(s!($name))
                    .ok_or_else(|| MfInitError::Export($name, GetLastError().0))?) }
            };
        }
        let startup: Startup = export!("MFStartup");
        let api = Self {
            attributes: export!("MFCreateAttributes"),
            device_manager: export!("MFCreateDXGIDeviceManager"),
            surface_buffer: export!("MFCreateDXGISurfaceBuffer"),
            memory_buffer: export!("MFCreateMemoryBuffer"),
            sample: export!("MFCreateSample"),
            media_type: export!("MFCreateMediaType"),
            enum_mfts: export!("MFTEnum2"),
        };
        let hr = unsafe { startup(MF_VERSION, MFSTARTUP_NOSOCKET) };
        if hr.is_err() { return Err(MfInitError::Startup(hr)); }
        Ok(api)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows::Win32::Foundation::{E_FAIL, ERROR_PROC_NOT_FOUND, SetLastError};

    #[test]
    fn missing_library_is_cached_across_callers() {
        let cache = Cache::new();
        let calls = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let tasks: Vec<_> = (0..8).map(|_| scope.spawn(|| {
                MfApi::cached(&cache, || {
                    calls.fetch_add(1, Ordering::Relaxed);
                    MfApi::load(w!("rc-test-missing-mfplat.dll"))
                }).err().unwrap()
            })).collect();
            let errors: Vec<_> = tasks.into_iter().map(|t| t.join().unwrap()).collect();
            assert!(matches!(errors[0], MfInitError::Load(_)));
            assert!(errors.iter().all(|e| *e == errors[0]));
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn each_required_export_and_startup_have_distinct_failures() {
        unsafe extern "system" fn fail_start(_: u32, _: u32) -> HRESULT { E_FAIL }
        let startup: unsafe extern "system" fn() -> isize = unsafe { std::mem::transmute(fail_start as Startup) };
        // On these failure paths only the correctly typed startup function can be called.
        for missing in ["MFStartup", "MFCreateAttributes", "MFCreateDXGIDeviceManager", "MFCreateDXGISurfaceBuffer",
            "MFCreateMemoryBuffer", "MFCreateSample", "MFCreateMediaType", "MFTEnum2", ""] {
            let error = unsafe { MfApi::start_with(|name| {
                if std::ffi::CStr::from_ptr(name.as_ptr().cast()).to_bytes() == missing.as_bytes() {
                    SetLastError(ERROR_PROC_NOT_FOUND);
                    None
                } else { Some(startup) }
            }) }.err().unwrap();
            if missing.is_empty() { assert_eq!(error, MfInitError::Startup(E_FAIL)); }
            else { assert_eq!(error, MfInitError::Export(missing, ERROR_PROC_NOT_FOUND.0)); }
        }
    }
}
