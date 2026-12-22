//! WASAPI process/endpoint loopback capture, host speaker volume guard, and viewer audio playback.

use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
    task::{Context as TaskContext, Poll, Waker},
};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use iroh::endpoint::RecvStream;
use rc_stream::wire::T_AUDIO_PCM24;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, error::TryRecvError};
use windows::{
    Win32::{
        Foundation::{E_NOINTERFACE, E_POINTER, HANDLE, PROPERTYKEY, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
                AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
                AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMNotificationClient, IMMNotificationClient_Impl,
                PKEY_AudioEngine_DeviceFormat, Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl},
                IActivateAudioInterfaceAsyncOperation,
                IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
                IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
                MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVE_FORMAT_PCM, WAVEFORMATEX,
                WAVEFORMATEXTENSIBLE, eConsole, eRender,
            },
            KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
            Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT},
        },
        System::{
            Com::{
                BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize, IAgileObject, IAgileObject_Impl,
                StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0},
            },
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
            Variant::VT_BLOB,
        },
    },
    core::{HRESULT, Interface, PCWSTR},
};

use super::codec::{
    CODEC_OPUS, CODEC_PCM24, DownmixResampler, Encoder, FRAME_SAMPLES, MAX_PACKET_BYTES, PcmFormat,
    SAMPLE_RATE, SampleFmt, SilenceGate, decode_pcm24, encode_pcm24, normalize_lossless_rate,
};
use rc_audio::{
    AudioPlayout, DecodedFrame, PushEvent, apply_gain_ramp, gain_step_15ms, next_gain,
    parse_wire_packets, volume_gain,
};
use crate::{log, proto::HOST_VOL_UNCHANGED};

/// Maximum lossless audio frame payload size accepted over the uni-stream (64 KB).
const MAX_LOSSLESS_FRAME: usize = 65_536;
/// Playback buffer kept in WASAPI beyond the jitter target.
const WASAPI_HEADROOM_MS: u32 = 25;

pub struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    pub fn init() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { uninit: false })
        } else {
            Err(windows::core::Error::from(hr).into())
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn stereo_f32_wfx(rate: u32) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: 2,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * 2 * 4,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

fn device_id(dev: &IMMDevice) -> Result<String> {
    unsafe {
        let pwstr = dev.GetId()?;
        let s = pwstr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        Ok(s)
    }
}

fn default_render_device(enumerator: &IMMDeviceEnumerator) -> Result<(IMMDevice, String)> {
    let dev = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }?;
    let id = device_id(&dev)?;
    Ok((dev, id))
}

fn default_render_rate(enumerator: &IMMDeviceEnumerator) -> Option<(String, u32)> {
    let (dev, id) = default_render_device(enumerator).ok()?;
    let ac: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }.ok()?;
    let mix_ptr = unsafe { ac.GetMixFormat() }.ok()?;
    let rate = unsafe { (*mix_ptr).nSamplesPerSec };
    unsafe { CoTaskMemFree(Some(mix_ptr as *const _)) };
    Some((id, normalize_lossless_rate(rate)))
}

/// Owned, auto-reset Win32 event. All users hold an Arc for the duration of any wait/callback.
pub(super) struct Event(std::os::windows::io::OwnedHandle);

impl Event {
    pub(super) fn new() -> Result<Arc<Self>> {
        use std::os::windows::io::FromRawHandle;
        let h = unsafe { CreateEventW(None, false, false, None) }?;
        Ok(Arc::new(Self(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(h.0) })))
    }

    fn handle(&self) -> HANDLE {
        use std::os::windows::io::AsRawHandle;
        HANDLE(self.0.as_raw_handle())
    }

    pub(super) fn signal(&self) {
        unsafe { SetEvent(self.handle()) }.expect("valid owned audio event");
    }
}

impl std::task::Wake for Event {
    fn wake(self: Arc<Self>) { self.signal(); }
    fn wake_by_ref(self: &Arc<Self>) { self.signal(); }
}

fn wait(handles: &[HANDLE], timeout_ms: u32) -> Result<Option<usize>> {
    let result = unsafe { WaitForMultipleObjects(handles, false, timeout_ms) };
    if result == WAIT_TIMEOUT {
        Ok(None)
    } else if result == WAIT_FAILED {
        Err(windows::core::Error::from_thread().into())
    } else {
        Ok(Some((result.0 - WAIT_OBJECT_0.0) as usize))
    }
}

#[windows_core::implement(IMMNotificationClient, IAgileObject)]
struct DeviceCallback(Arc<Event>);
impl IAgileObject_Impl for DeviceCallback_Impl {}
impl IMMNotificationClient_Impl for DeviceCallback_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> { Ok(()) }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole { self.0.signal(); }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, key: &PROPERTYKEY) -> windows::core::Result<()> {
        if *key == PKEY_AudioEngine_DeviceFormat { self.0.signal(); }
        Ok(())
    }
}

struct DeviceSubscription<'a>(&'a IMMDeviceEnumerator, IMMNotificationClient);
impl<'a> DeviceSubscription<'a> {
    fn new(enumerator: &'a IMMDeviceEnumerator, event: Arc<Event>) -> Result<Self> {
        let callback: IMMNotificationClient = DeviceCallback(event).into();
        unsafe { enumerator.RegisterEndpointNotificationCallback(&callback) }?;
        Ok(Self(enumerator, callback))
    }
}
impl Drop for DeviceSubscription<'_> {
    fn drop(&mut self) {
        if let Err(e) = unsafe { self.0.UnregisterEndpointNotificationCallback(&self.1) } {
            log!("audio: unregister endpoint notifications: {e}");
        }
    }
}

#[windows_core::implement(IAudioEndpointVolumeCallback, IAgileObject)]
struct VolumeCallback(Arc<Event>);
impl IAgileObject_Impl for VolumeCallback_Impl {}
impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        self.0.signal();
        Ok(())
    }
}

fn effective_lossless_rate(host_rate: u32, viewer_max_rate: u32) -> u32 {
    let h = normalize_lossless_rate(host_rate);
    if viewer_max_rate == 0 {
        h
    } else {
        h.min(normalize_lossless_rate(viewer_max_rate))
    }
}

fn parse_mix_format(wfx_ptr: *const WAVEFORMATEX) -> Result<(PcmFormat, usize)> {
    let wfx = unsafe { ptr::read_unaligned(wfx_ptr) };
    let tag = wfx.wFormatTag as u32;
    let channels = wfx.nChannels;
    let rate = wfx.nSamplesPerSec;
    let bits = wfx.wBitsPerSample;
    let block_align = wfx.nBlockAlign as usize;

    let sample = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
        SampleFmt::F32
    } else if tag == WAVE_FORMAT_PCM && bits == 16 {
        SampleFmt::I16
    } else if tag == WAVE_FORMAT_PCM && bits == 24 {
        SampleFmt::I24
    } else if tag == WAVE_FORMAT_PCM && bits == 32 {
        SampleFmt::I32
    } else if tag == WAVE_FORMAT_EXTENSIBLE && wfx.cbSize >= 22 {
        let wfxe = unsafe { ptr::read_unaligned(wfx_ptr as *const WAVEFORMATEXTENSIBLE) };
        let sub = wfxe.SubFormat;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
            SampleFmt::F32
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
            SampleFmt::I16
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 24 {
            SampleFmt::I24
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 32 {
            SampleFmt::I32
        } else {
            bail!("unsupported extensible WASAPI format: bits={bits}");
        }
    } else {
        bail!("unsupported WASAPI format: tag={tag} bits={bits}");
    };

    if channels == 0 || rate == 0 || block_align == 0 {
        bail!("invalid WASAPI mix format: rate={rate} ch={channels} align={block_align}");
    }
    Ok((PcmFormat { rate, channels, sample }, block_align))
}

#[windows_core::implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationHandler {
    tx: Mutex<Option<std::sync::mpsc::Sender<windows::core::Result<IAudioClient>>>>,
}

impl IAgileObject_Impl for ActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        op: windows_core::Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let res = (|| -> windows::core::Result<IAudioClient> {
            let op = op.as_ref().ok_or(windows::core::Error::from(E_POINTER))?;
            let mut hr = HRESULT(0);
            let mut iface = None;
            unsafe { op.GetActivateResult(&mut hr, &mut iface)? };
            hr.ok()?;
            let unk = iface.ok_or(windows::core::Error::from(E_NOINTERFACE))?;
            unk.cast::<IAudioClient>()
        })();
        if let Some(tx) = self.tx.lock().unwrap().take() {
            let _ = tx.send(res);
        }
        Ok(())
    }
}

/// Activates a process loopback client that excludes our own process tree.
fn activate_process_loopback() -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: std::process::id(),
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Wrap in ManuallyDrop so PROPVARIANT's Drop does not call PropVariantClear /
    // CoTaskMemFree on our stack-allocated `params`.
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
                    },
                },
            }),
        },
    });

    let (tx, rx) = std::sync::mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler =
        ActivationHandler { tx: Mutex::new(Some(tx)) }.into();
    let _op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop as *const PROPVARIANT),
            &handler,
        )
    }
    .context("ActivateAudioInterfaceAsync process loopback")?;

    rx.recv_timeout(Duration::from_secs(2))
        .context("process loopback activation timed out")?
        .context("process loopback activation failed")
}

fn open_process_loopback(target_rate: u32, event: &Event) -> Result<(IAudioClient, PcmFormat, usize)> {
    let auto_flags =
        AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    let mut rate = target_rate;
    let mut flags = auto_flags;
    loop {
        // Even a failed Initialize can leave the client unusable for a second attempt.
        let audio_client = activate_process_loopback()?;
        let wfx = stereo_f32_wfx(rate);
        let Err(e) = (unsafe {
            audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 1_000_000, 0, &wfx, None)
        }) else {
            unsafe { audio_client.SetEventHandle(event.handle()) }?;
            return Ok((audio_client, PcmFormat { rate, channels: 2, sample: SampleFmt::F32 }, 8));
        };

        if flags == auto_flags {
            log!("audio capture: Initialize at {rate} Hz failed ({e}); retrying without auto conversion");
            flags = AUDCLNT_STREAMFLAGS_LOOPBACK;
        } else if rate != SAMPLE_RATE {
            log!("audio capture: Initialize at {rate} Hz failed ({e}); retrying at {SAMPLE_RATE} Hz");
            rate = SAMPLE_RATE;
            flags = auto_flags;
        } else {
            return Err(e).context("IAudioClient::Initialize process loopback at 48 kHz");
        }
    }
}

fn open_endpoint_loopback(
    enumerator: &IMMDeviceEnumerator,
    target_rate: u32,
) -> Result<(IAudioClient, PcmFormat, usize, String)> {
    let (dev, cur_id) = default_render_device(enumerator).context("default render device")?;
    let audio_client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }.context("Activate IAudioClient")?;
    let wfx = stereo_f32_wfx(target_rate);
    let auto_loopback =
        AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    let (fmt, block_align) = if unsafe {
        audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, auto_loopback, 1_000_000, 0, &wfx, None)
    }
    .is_ok()
    {
        (PcmFormat { rate: target_rate, channels: 2, sample: SampleFmt::F32 }, 8)
    } else {
        let mix_ptr = unsafe { audio_client.GetMixFormat() }.context("GetMixFormat")?;
        let fmt_res = parse_mix_format(mix_ptr);
        let init_res = fmt_res.and_then(|(fmt, block_align)| {
            unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    1_000_000,
                    0,
                    mix_ptr,
                    None,
                )
            }
            .context("IAudioClient::Initialize loopback")?;
            Ok((fmt, block_align))
        });
        unsafe { CoTaskMemFree(Some(mix_ptr as *const _)) };
        init_res?
    };
    Ok((audio_client, fmt, block_align, cur_id))
}

fn normalize_host_target(target: u8) -> u8 {
    if target <= 100 { target } else { HOST_VOL_UNCHANGED }
}

fn scalar_to_pct(scalar: f32) -> u8 {
    if !scalar.is_finite() {
        return 0;
    }
    (scalar.clamp(0.0, 1.0) * 100.0).round() as u8
}

fn pct_to_scalar(pct: u8) -> f32 {
    (pct.min(100) as f32 / 100.0).clamp(0.0, 1.0)
}

/// Controls the host's default render endpoint volume (`0..=100%`) without
/// restoring prior volume or mute state on disconnect.
struct HostVolumeGuard {
    enumerator: IMMDeviceEnumerator,
    callback: IAudioEndpointVolumeCallback,
    endpoint: Option<(String, IAudioEndpointVolume)>,
    target: u8,
    last_applied: Option<(String, u8)>,
    last_reported: Option<(u8, bool)>,
    apply_failed: bool,
}

impl HostVolumeGuard {
    fn new(enumerator: IMMDeviceEnumerator, event: Arc<Event>) -> Self {
        let mut guard = Self {
            enumerator,
            callback: VolumeCallback(event).into(),
            endpoint: None,
            target: HOST_VOL_UNCHANGED,
            last_applied: None,
            last_reported: None,
            apply_failed: false,
        };
        guard.refresh_endpoint();
        guard
    }

    /// Forces the next `set_target` call to re-apply to WASAPI even if the
    /// numeric target matches `last_applied` (e.g. viewer re-selected a level
    /// after a local volume change on the host).
    pub fn invalidate_applied(&mut self) {
        self.last_applied = None;
        self.apply_failed = false;
    }

    pub fn set_target(&mut self, target: u8) -> Option<(u8, bool)> {
        let target = normalize_host_target(target);
        let prev_target = self.target;
        self.target = target;
        if target == HOST_VOL_UNCHANGED {
            self.apply_failed = false;
            if prev_target == HOST_VOL_UNCHANGED && self.last_applied.is_none() {
                return None;
            }
            self.last_applied = None;
            return self.sample_state();
        }
        if self.last_applied.as_ref().is_some_and(|(_, t)| *t == target) {
            return None;
        }
        if self.apply_failed && prev_target == target {
            return None;
        }
        self.apply_target()
    }

    // All endpoint activation and registration stays on the capture thread.
    fn refresh_endpoint(&mut self) {
        let result = (|| -> Result<()> {
            let (device, id) = default_render_device(&self.enumerator)?;
            if self.endpoint.as_ref().is_some_and(|(cached, _)| *cached == id) {
                return Ok(());
            }
            self.unbind();
            let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }?;
            unsafe { volume.RegisterControlChangeNotify(&self.callback) }?;
            self.endpoint = Some((id, volume));
            Ok(())
        })();
        if let Err(e) = result {
            self.unbind();
            log!("audio: host volume endpoint unavailable: {e:#}");
        }
    }

    fn unbind(&mut self) {
        if let Some((_, volume)) = self.endpoint.take() {
            if let Err(e) = unsafe { volume.UnregisterControlChangeNotify(&self.callback) } {
                log!("audio: unregister endpoint volume notification: {e}");
            }
            self.invalidate_applied();
        }
    }

    fn apply_target(&mut self) -> Option<(u8, bool)> {
        let target = self.target;
        if target > 100 {
            return None;
        }
        let (id, vol) = self.endpoint.as_ref()?;
        let result = unsafe {
            if target == 0 {
                vol.SetMute(true, ptr::null())
            } else {
                vol.SetMasterVolumeLevelScalar(pct_to_scalar(target), ptr::null())
                    .and_then(|()| vol.SetMute(false, ptr::null()))
            }
        };
        if let Err(e) = result {
            log!("audio: set host volume: {e}");
            self.apply_failed = true;
            return self.sample_state();
        }
        self.apply_failed = false;
        self.last_applied = Some((id.clone(), target));
        self.sample_state()
    }

    fn sample_state(&mut self) -> Option<(u8, bool)> {
        let (_, vol) = self.endpoint.as_ref()?;
        let scalar = unsafe { vol.GetMasterVolumeLevelScalar() }.ok()?;
        let muted = unsafe { vol.GetMute() }.ok()?.as_bool();
        let state = (scalar_to_pct(scalar), muted);
        if self.last_reported == Some(state) {
            return None;
        }
        self.last_reported = Some(state);
        Some(state)
    }
}

impl Drop for HostVolumeGuard {
    fn drop(&mut self) { self.unbind(); }
}

pub struct CaptureState {
    pub stop: AtomicBool,
    pub enabled: AtomicBool,
    pub channels: AtomicU8,
    pub lossless: AtomicBool,
    pub max_rate_hz: AtomicU32,
    pub host_volume: AtomicU8,
    pub host_volume_gen: AtomicU32,
    pub red_level: Arc<AtomicU8>,
    cmd_evt: Option<Arc<Event>>,
}

impl CaptureState {
    pub fn new(enabled: bool, channels: u8, lossless: bool) -> Self {
        Self::new_with_red_level(enabled, channels, lossless, Arc::new(AtomicU8::new(0)))
    }

    pub fn new_with_red_level(enabled: bool, channels: u8, lossless: bool, red_level: Arc<AtomicU8>) -> Self {
        Self {
            stop: AtomicBool::new(false),
            enabled: AtomicBool::new(enabled),
            channels: AtomicU8::new(channels.clamp(1, 2)),
            lossless: AtomicBool::new(lossless),
            max_rate_hz: AtomicU32::new(0),
            host_volume: AtomicU8::new(HOST_VOL_UNCHANGED),
            host_volume_gen: AtomicU32::new(0),
            red_level,
            cmd_evt: Event::new().ok(),
        }
    }

    /// Wakes a sleeping capture loop immediately after updating control atomics.
    pub fn notify(&self) {
        if let Some(evt) = &self.cmd_evt {
            evt.signal();
        }
    }
}

pub enum CaptureEvent<'a> {
    Packet { codec: u8, seq: u16, ch: u8, rate: u32, payload: &'a [u8] },
    HostState { volume: u8, muted: bool },
}

pub struct CaptureLoop;

impl CaptureLoop {
    /// Runs the capture loop and emits encoded audio packets and host speaker volume/mute updates.
    pub fn run(shared: &CaptureState, mut emit: impl FnMut(CaptureEvent<'_>) -> bool) -> Result<()> {
        let _com = ComGuard::init().context("COM init for audio capture")?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.context("MMDeviceEnumerator")?;
        let dev_evt = Event::new()?;
        let volume_evt = Event::new()?;
        let _devices = DeviceSubscription::new(&enumerator, dev_evt.clone())?;
        let mut vol_guard = HostVolumeGuard::new(enumerator.clone(), volume_evt.clone());
        let mut last_vol_gen = shared.host_volume_gen.load(Ordering::Relaxed);
        let init_state = match vol_guard.set_target(shared.host_volume.load(Ordering::Relaxed)) {
            Some(s) => Some(s),
            None => vol_guard.sample_state(),
        };
        if let Some((volume, muted)) = init_state
            && !emit(CaptureEvent::HostState { volume, muted })
        {
            return Ok(());
        }
        let mut encoder = Encoder::new(2)?;
        let mut resampler = DownmixResampler::new();
        let mut gate = SilenceGate::new();
        let mut pcm_acc: Vec<f32> = Vec::new();
        let mut opus_buf = [0u8; MAX_PACKET_BYTES];
        let mut pcm24_buf: Vec<u8> = Vec::new();
        let mut seq: u16 = 0;

        while !shared.stop.load(Ordering::Acquire) {
            let cur_gen = shared.host_volume_gen.load(Ordering::Relaxed);
            if cur_gen != last_vol_gen {
                last_vol_gen = cur_gen;
                vol_guard.invalidate_applied();
            }
            if let Some((volume, muted)) = vol_guard.set_target(shared.host_volume.load(Ordering::Relaxed))
                && !emit(CaptureEvent::HostState { volume, muted })
            {
                return Ok(());
            }
            if !shared.enabled.load(Ordering::Acquire) {
                let waited = if let Some(cmd_evt) = &shared.cmd_evt {
                    wait(&[dev_evt.handle(), volume_evt.handle(), cmd_evt.handle()], INFINITE)?
                } else {
                    wait(&[dev_evt.handle(), volume_evt.handle()], 50)?
                };
                match waited {
                    Some(0) => vol_guard.refresh_endpoint(),
                    Some(1) => {}
                    _ => continue,
                }
                if let Some((volume, muted)) = vol_guard.sample_state()
                    && !emit(CaptureEvent::HostState { volume, muted })
                {
                    return Ok(());
                }
                continue;
            }

            let audio_evt = Event::new()?;

            let cur_lossless = shared.lossless.load(Ordering::Relaxed);
            let cur_max_rate = shared.max_rate_hz.load(Ordering::Relaxed);
            let default_info = default_render_rate(&enumerator);
            let host_rate = default_info.as_ref().map(|(_, r)| *r).unwrap_or(SAMPLE_RATE);
            let target_rate = if cur_lossless {
                effective_lossless_rate(host_rate, cur_max_rate)
            } else {
                SAMPLE_RATE
            };
            let cur_id = default_info.map(|(id, _)| id);

            let (audio_client, fmt, block_align, using_process_loopback) =
                match open_process_loopback(target_rate, &audio_evt) {
                    Ok((ac, fmt, align)) => (ac, fmt, align, true),
                    Err(e) => {
                        log!("audio capture: process loopback unavailable ({e:#}); trying endpoint loopback");
                        let (ac, fmt, align, _) = open_endpoint_loopback(&enumerator, target_rate)?;
                        (ac, fmt, align, false)
                    }
                };

            let (capture_wait, cmd_idx, audio_idx) = if using_process_loopback {
                if shared.cmd_evt.is_some() {
                    (INFINITE, Some(2usize), Some(3usize))
                } else {
                    (100, None, Some(2usize))
                }
            } else {
                let mut period = 0i64;
                unsafe { audio_client.GetDevicePeriod(Some(&mut period), None) }?;
                anyhow::ensure!(period > 0, "invalid WASAPI device period: {period}");
                let period_ms = u32::try_from((period - 1) / 10_000 + 1)?;
                let cmd_idx = shared.cmd_evt.as_ref().map(|_| 2usize);
                (period_ms, cmd_idx, None)
            };
            let mut event_buf = [HANDLE::default(); 4];
            let mut n_events = 2usize;
            event_buf[0] = dev_evt.handle();
            event_buf[1] = volume_evt.handle();
            if let Some(cmd_evt) = &shared.cmd_evt {
                event_buf[n_events] = cmd_evt.handle();
                n_events += 1;
            }
            if using_process_loopback {
                event_buf[n_events] = audio_evt.handle();
                n_events += 1;
            }
            let events = &event_buf[..n_events];
            let cap_client: IAudioCaptureClient =
                unsafe { audio_client.GetService() }.context("GetService IAudioCaptureClient")?;
            unsafe { audio_client.Start() }.context("IAudioClient::Start loopback")?;
            if using_process_loopback {
                log!(
                    "audio capture: process loopback {} Hz, {} ch ({})",
                    fmt.rate,
                    fmt.channels,
                    if cur_lossless { "lossless PCM24" } else { "Opus" }
                );
            } else {
                log!(
                    "audio capture: endpoint loopback {} Hz, {} ch ({:?})",
                    fmt.rate,
                    fmt.channels,
                    fmt.sample
                );
            }

            let mut last_ch = shared.channels.load(Ordering::Relaxed).clamp(1, 2);
            let frame_samples = if cur_lossless {
                (target_rate as usize / 100).max(1) // 10 ms frames
            } else {
                FRAME_SAMPLES // 20 ms frames at 48 kHz
            };
            let hangover_frames = if cur_lossless { 50 } else { 25 }; // 500 ms hangover
            pcm_acc.clear();
            resampler.reset();
            gate.reset();

            'reopen: while !shared.stop.load(Ordering::Relaxed) && shared.enabled.load(Ordering::Relaxed) {
                let cur_gen = shared.host_volume_gen.load(Ordering::Relaxed);
                if cur_gen != last_vol_gen {
                    last_vol_gen = cur_gen;
                    vol_guard.invalidate_applied();
                }
                if let Some((volume, muted)) = vol_guard.set_target(shared.host_volume.load(Ordering::Relaxed))
                    && !emit(CaptureEvent::HostState { volume, muted })
                {
                    let _ = unsafe { audio_client.Stop() };
                    return Ok(());
                }
                if shared.lossless.load(Ordering::Relaxed) != cur_lossless {
                    break 'reopen;
                }
                if cur_lossless && shared.max_rate_hz.load(Ordering::Relaxed) != cur_max_rate {
                    break 'reopen;
                }
                let ch = shared.channels.load(Ordering::Relaxed).clamp(1, 2);
                if ch != last_ch {
                    last_ch = ch;
                    pcm_acc.clear();
                    resampler.reset();
                    gate.reset();
                }

                let event = wait(events, capture_wait)?;
                if event == Some(0) {
                    vol_guard.refresh_endpoint();
                }
                if matches!(event, Some(0 | 1)) {
                    if let Some((volume, muted)) = vol_guard.sample_state()
                        && !emit(CaptureEvent::HostState { volume, muted })
                    {
                        let _ = unsafe { audio_client.Stop() };
                        return Ok(());
                    }
                }
                if event == Some(0) {
                    // Process loopback with Opus uses neither the default endpoint ID nor its mix rate.
                    let latest = if !using_process_loopback || cur_lossless {
                        default_render_rate(&enumerator)
                    } else {
                        None
                    };
                    if !using_process_loopback
                        && latest.as_ref().map(|(id, _)| id.as_str()) != cur_id.as_deref()
                    {
                        log!("audio capture: default output device switched");
                        break 'reopen;
                    }
                    if cur_lossless
                        && let Some((_, r)) = latest
                        && effective_lossless_rate(r, cur_max_rate) != target_rate
                    {
                        log!(
                            "audio capture: effective lossless rate changed ({target_rate} -> {} Hz)",
                            effective_lossless_rate(r, cur_max_rate)
                        );
                        break 'reopen;
                    }
                }
                if cmd_idx.is_some() && event == cmd_idx {
                    continue 'reopen;
                }
                // A non-audio wake only checks owner commands on process loopback. Endpoint loopback
                // has no audio event: its device period timeout is the packet-read deadline.
                if using_process_loopback && event != audio_idx {
                    continue 'reopen;
                }

                loop {
                    let pkt_frames = match unsafe { cap_client.GetNextPacketSize() } {
                        Ok(n) => n,
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => break 'reopen,
                        Err(e) => {
                            let _ = unsafe { audio_client.Stop() };
                            return Err(e.into());
                        }
                    };
                    if pkt_frames == 0 {
                        break;
                    }
                    let mut data = ptr::null_mut();
                    let mut num_frames = 0u32;
                    let mut flags = 0u32;
                    match unsafe { cap_client.GetBuffer(&mut data, &mut num_frames, &mut flags, None, None) } {
                        Ok(()) => {}
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => break 'reopen,
                        Err(e) => {
                            let _ = unsafe { audio_client.Stop() };
                            return Err(e.into());
                        }
                    }
                    if num_frames > 0 {
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                            resampler.reset();
                            let out_frames = (num_frames as u64 * target_rate as u64 / fmt.rate as u64) as usize;
                            pcm_acc.resize(pcm_acc.len() + out_frames * ch as usize, 0.0);
                        } else if fmt.sample == SampleFmt::F32
                            && fmt.channels == 2
                            && fmt.rate == target_rate
                            && ch == 2
                        {
                            let n_floats = num_frames as usize * 2;
                            if (data as usize).is_multiple_of(std::mem::align_of::<f32>()) {
                                let src = unsafe { std::slice::from_raw_parts(data as *const f32, n_floats) };
                                pcm_acc.extend_from_slice(src);
                            } else {
                                let raw = unsafe { std::slice::from_raw_parts(data, num_frames as usize * block_align) };
                                pcm_acc.reserve(n_floats);
                                for chunk in raw.chunks_exact(4) {
                                    pcm_acc.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                                }
                            }
                        } else {
                            let byte_len = num_frames as usize * block_align;
                            let raw = unsafe { std::slice::from_raw_parts(data, byte_len) };
                            resampler.process_raw(raw, fmt, target_rate, ch as usize, &mut pcm_acc);
                        }
                    }
                    if let Err(e) = unsafe { cap_client.ReleaseBuffer(num_frames) } {
                        if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                            break 'reopen;
                        }
                        let _ = unsafe { audio_client.Stop() };
                        return Err(e.into());
                    }
                }

                let frame_floats = frame_samples * ch as usize;
                // Bound accumulation if capture thread is delayed.
                if pcm_acc.len() > frame_floats * 12 {
                    let drop_n = ((pcm_acc.len() - frame_floats * 2) / ch as usize) * ch as usize;
                    pcm_acc.drain(..drop_n);
                }
                let mut consumed = 0;
                while pcm_acc.len() - consumed >= frame_floats {
                    let frame = &pcm_acc[consumed..consumed + frame_floats];
                    if gate.check_hangover(frame, hangover_frames) {
                        if cur_lossless {
                            encode_pcm24(frame, &mut pcm24_buf);
                            if !emit(CaptureEvent::Packet {
                                codec: CODEC_PCM24,
                                seq,
                                ch,
                                rate: target_rate,
                                payload: &pcm24_buf,
                            }) {
                                let _ = unsafe { audio_client.Stop() };
                                return Ok(());
                            }
                            seq = seq.wrapping_add(1);
                        } else {
                            encoder.set_red_level(shared.red_level.load(Ordering::Relaxed));
                            if let Ok(len) = encoder.encode(ch, frame, &mut opus_buf) {
                                if !emit(CaptureEvent::Packet {
                                    codec: CODEC_OPUS,
                                    seq,
                                    ch,
                                    rate: SAMPLE_RATE,
                                    payload: &opus_buf[..len],
                                }) {
                                    let _ = unsafe { audio_client.Stop() };
                                    return Ok(());
                                }
                                seq = seq.wrapping_add(1);
                            }
                        }
                    }
                    consumed += frame_floats;
                }
                if consumed == pcm_acc.len() {
                    pcm_acc.clear();
                } else if consumed > 0 {
                    pcm_acc.drain(..consumed);
                }

            }

            let _ = unsafe { audio_client.Stop() };
            if !shared.stop.load(Ordering::Relaxed) && shared.enabled.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }
}

/// Reads framed lossless PCM24 packets from a `STREAM_AUDIO` unidirectional QUIC stream
/// and forwards them into the viewer's audio player channel.
pub async fn recv_lossless_stream(mut r: RecvStream, tx: UnboundedSender<Bytes>) {
    let mut len_buf = [0u8; 4];
    loop {
        if r.read_exact(&mut len_buf).await.is_err() {
            break;
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if !(8..=MAX_LOSSLESS_FRAME).contains(&len) {
            let _ = r.stop(0u32.into());
            break;
        }
        let mut body = vec![0u8; len];
        if r.read_exact(&mut body).await.is_err() {
            break;
        }
        if body[0] != CODEC_PCM24 {
            continue;
        }
        // Replace codec tag with internal wire discriminator T_AUDIO_PCM24 in-place.
        body[0] = T_AUDIO_PCM24;
        if tx.send(Bytes::from(body)).is_err() {
            let _ = r.stop(0u32.into());
            break;
        }
    }
}

fn drain_rx(rx: &mut UnboundedReceiver<Bytes>) -> bool {
    loop {
        match rx.try_recv() {
            Ok(_) => {}
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return false,
        }
    }
}

/// Keeps at most ~2 ms of buffered audio and fades it linearly to 0.0 so codec
/// switches do not click or pop.
fn fade_out_tail(pcm_queue: &mut VecDeque<f32>, rate: u32, ch: usize) {
    if ch == 0 {
        pcm_queue.clear();
        return;
    }
    let fade_frames = (rate as usize / 500).max(1);
    let keep_floats = fade_frames * ch;
    if pcm_queue.len() > keep_floats {
        pcm_queue.truncate(keep_floats);
    }
    let actual_frames = pcm_queue.len() / ch;
    if actual_frames == 0 {
        pcm_queue.clear();
        return;
    }
    for f in 0..actual_frames {
        let gain = 1.0 - (f + 1) as f32 / actual_frames as f32;
        for c in 0..ch {
            if let Some(s) = pcm_queue.get_mut(f * ch + c) {
                *s *= gain;
            }
        }
    }
}

pub struct Player;

impl Player {
    /// Runs the audio player with an explicit `reset` signal (set on reconnect or
    /// host handoff so sequence numbers restarting from 0 are accepted immediately).
    pub fn run_with_reset(rx: UnboundedReceiver<Bytes>, signal: Arc<super::PlayerSignal>) {
        Self::run_for(super::config::current(), rx, signal)
    }

    pub fn run_for(session: Arc<super::config::AudioSession>, mut rx: UnboundedReceiver<Bytes>, signal: Arc<super::PlayerSignal>) {
        if let Err(e) = Self::run_inner(&session, &mut rx, &signal) {
            log!("audio playback ended: {e:#}");
        }
    }

    fn run_inner(session: &super::config::AudioSession, rx: &mut UnboundedReceiver<Bytes>, signal: &super::PlayerSignal) -> Result<()> {
        let _com = ComGuard::init().context("COM init for audio playback")?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.context("MMDeviceEnumerator")?;
        let dev_evt = Event::new()?;
        let _devices = DeviceSubscription::new(&enumerator, dev_evt.clone())?;
        let wake = &signal.wake;
        let waker = Waker::from(wake.clone());
        let mut cx = TaskContext::from_waker(&waker);
        session.register_player_wake(wake);
        let control_events = [dev_evt.handle(), wake.handle()];
        let (stop, reset) = (&signal.stop, &signal.reset);

        let mut playout = AudioPlayout::new(false)?;
        let mut resampler = DownmixResampler::new();
        let mut pcm_queue: VecDeque<f32> = VecDeque::new();
        let mut pcm24_f32: Vec<f32> = Vec::new();
        let mut resampled_buf: Vec<f32> = Vec::new();

        while !stop.load(Ordering::Acquire) {
            if reset.swap(false, Ordering::AcqRel) {
                playout.reset();
                pcm_queue.clear();
                resampler.reset();
            }

            let audio_evt = Event::new()?;
            let Ok((dev, cur_id)) = default_render_device(&enumerator) else {
                if !drain_rx(rx) {
                    return Ok(());
                }
                wait(&control_events, 500)?;
                continue;
            };

            let Ok(audio_client) = (unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) }) else {
                if !drain_rx(rx) {
                    return Ok(());
                }
                wait(&control_events, 500)?;
                continue;
            };

            let native_rate = if let Ok(mix_ptr) = unsafe { audio_client.GetMixFormat() } {
                let rate = unsafe { (*mix_ptr).nSamplesPerSec };
                unsafe { CoTaskMemFree(Some(mix_ptr as *const _)) };
                Some(normalize_lossless_rate(rate))
            } else { None };

            let active_rate = playout.active_rate();
            let req_wfx = stereo_f32_wfx(active_rate);
            let auto_flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let fmt = if unsafe {
                audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, auto_flags, 1_000_000, 0, &req_wfx, None)
            }
            .is_ok()
            {
                log!("audio playback: {} Hz, 2 ch (F32, Windows SRC/upmix)", active_rate);
                PcmFormat { rate: active_rate, channels: 2, sample: SampleFmt::F32 }
            } else {
                let Ok(mix_ptr) = (unsafe { audio_client.GetMixFormat() }) else {
                    if !drain_rx(rx) {
                        return Ok(());
                    }
                    wait(&control_events, 500)?;
                    continue;
                };
                let fmt_res = parse_mix_format(mix_ptr);
                let init_res = fmt_res.and_then(|(fmt, _)| {
                    unsafe { audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 1_000_000, 0, mix_ptr, None) }?;
                    Ok(fmt)
                });
                unsafe { CoTaskMemFree(Some(mix_ptr as *const _)) };
                let Ok(fmt) = init_res else {
                    if !drain_rx(rx) {
                        return Ok(());
                    }
                    wait(&control_events, 500)?;
                    continue;
                };
                log!("audio playback: {} Hz, {} ch ({:?}, native mix fallback)", fmt.rate, fmt.channels, fmt.sample);
                fmt
            };

            unsafe { audio_client.SetEventHandle(audio_evt.handle()) }?;
            let events = [dev_evt.handle(), wake.handle(), audio_evt.handle()];
            if let Some(rate) = native_rate {
                session.set_viewer_rate_hz(rate);
            }
            session.set_active_rate_hz(active_rate);
            let buffer_frames = unsafe { audio_client.GetBufferSize() }?;
            let render_client: IAudioRenderClient = unsafe { audio_client.GetService() }?;
            let mut stream_running = if session.playback_enabled() {
                unsafe { audio_client.Start() }?;
                true
            } else {
                false
            };

            resampler.reset();
            pcm_queue.clear();
            playout.on_device_reopened();
            let mut device_changed = false;
            let mut cur_gain = if stream_running {
                volume_gain(session.viewer_volume())
            } else {
                0.0
            };
            let dev_ch = fmt.channels as usize;
            let dev_10ms_floats = (fmt.rate as usize / 100).max(1) * dev_ch;
            let max_queue_floats = dev_10ms_floats * 12; // ~120 ms cap

            'reopen: while !stop.load(Ordering::Acquire) {
                if device_changed {
                    let latest = default_render_rate(&enumerator);
                    if latest.as_ref().map(|(id, _)| id) != Some(&cur_id)
                        || latest.as_ref().map(|(_, rate)| *rate) != native_rate {
                        break 'reopen;
                    }
                }
                if reset.swap(false, Ordering::AcqRel) {
                    playout.reset();
                    pcm_queue.clear();
                    resampler.reset();
                }

                if !session.playback_enabled() {
                    loop {
                        match rx.poll_recv(&mut cx) {
                            Poll::Ready(Some(_)) => {}
                            Poll::Ready(None) => return Ok(()),
                            Poll::Pending => break,
                        }
                    }
                    if stream_running {
                        let _ = unsafe { audio_client.Stop() };
                        let _ = unsafe { audio_client.Reset() };
                        stream_running = false;
                    }
                    cur_gain = 0.0;
                    playout.reset();
                    pcm_queue.clear();
                    resampler.reset();
                    device_changed = wait(&control_events, INFINITE)? == Some(0);
                    continue 'reopen;
                }

                if !stream_running {
                    if let Err(e) = unsafe { audio_client.Start() } {
                        if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                            break 'reopen;
                        }
                        return Err(e.into());
                    }
                    stream_running = true;
                }

                loop {
                    match rx.poll_recv(&mut cx) {
                        Poll::Ready(Some(d)) => {
                            let Some(pkts) = parse_wire_packets(&d) else {
                                continue;
                            };
                            if !session.playback_enabled() {
                                continue;
                            }
                            let now = Instant::now();
                            for pkt in pkts {
                                match playout.push_packet(pkt, now, pcm_queue.is_empty()) {
                                    PushEvent::None | PushEvent::StaleReset | PushEvent::ChannelChanged(_) => {}
                                    PushEvent::RateChanged(_) => {
                                        pcm_queue.clear();
                                        resampler.reset();
                                        break 'reopen;
                                    }
                                    PushEvent::CodecChanged => {
                                        fade_out_tail(&mut pcm_queue, fmt.rate, dev_ch);
                                        resampler.reset();
                                    }
                                    PushEvent::SeqJump => {
                                        pcm_queue.clear();
                                        resampler.reset();
                                    }
                                }
                            }
                        }
                        Poll::Pending => break,
                        Poll::Ready(None) => {
                            let _ = unsafe { audio_client.Stop() };
                            return Ok(());
                        }
                    }
                }

                let padding = match unsafe { audio_client.GetCurrentPadding() } {
                    Ok(p) => p,
                    Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => break 'reopen,
                    Err(e) => {
                        let _ = unsafe { audio_client.Stop() };
                        return Err(e.into());
                    }
                };

                let now = Instant::now();
                let enabled = session.playback_enabled();
                let mut target_wasapi_frames = 0usize;
                if !enabled {
                    cur_gain = 0.0;
                    playout.reset();
                    pcm_queue.clear();
                } else {
                    playout.tick_and_prime(now);
                    target_wasapi_frames = ((fmt.rate as usize * (playout.target_ms() + WASAPI_HEADROOM_MS) as usize) / 1000)
                        .min(buffer_frames as usize);

                    if playout.is_primed() {
                        while (padding as usize + (pcm_queue.len() / dev_ch)) < target_wasapi_frames
                            && pcm_queue.len() < max_queue_floats
                        {
                            let sw_frames = pcm_queue.len() / dev_ch;
                            let buffered_ms =
                                (((padding as usize + sw_frames) as u64 * 1000) / fmt.rate as u64) as u32;
                            let Some(frame) = playout.next_frame(now, buffered_ms) else {
                                break;
                            };
                            match frame {
                                DecodedFrame::Pcm24 { ch, rate, payload } => {
                                    decode_pcm24(&payload, &mut pcm24_f32);
                                    if ch as usize == dev_ch && rate == fmt.rate {
                                        pcm_queue.extend(pcm24_f32.iter().copied());
                                    } else {
                                        resampled_buf.clear();
                                        resampler.process_f32(
                                            &pcm24_f32,
                                            rate,
                                            ch as usize,
                                            fmt.rate,
                                            dev_ch,
                                            &mut resampled_buf,
                                        );
                                        pcm_queue.extend(resampled_buf.iter().copied());
                                    }
                                }
                                DecodedFrame::Opus { ch, samples } => {
                                    if ch as usize == dev_ch && SAMPLE_RATE == fmt.rate {
                                        pcm_queue.extend(samples.iter().copied());
                                    } else {
                                        resampled_buf.clear();
                                        resampler.process_f32(
                                            samples,
                                            SAMPLE_RATE,
                                            ch as usize,
                                            fmt.rate,
                                            dev_ch,
                                            &mut resampled_buf,
                                        );
                                        pcm_queue.extend(resampled_buf.iter().copied());
                                    }
                                }
                            }
                        }
                        if pcm_queue.len() > max_queue_floats {
                            let drop_n = ((pcm_queue.len() - max_queue_floats) / dev_ch) * dev_ch;
                            pcm_queue.drain(..drop_n);
                        }
                        let _ = playout.check_idle(now, pcm_queue.is_empty(), padding == 0);
                    }
                }

                let avail = target_wasapi_frames.saturating_sub(padding as usize);
                let queued_frames = pcm_queue.len() / dev_ch;
                let frames_to_write = avail.min(queued_frames);

                if frames_to_write > 0 {
                    let buf_ptr = match unsafe { render_client.GetBuffer(frames_to_write as u32) } {
                        Ok(p) => p,
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => break 'reopen,
                        Err(e) => {
                            let _ = unsafe { audio_client.Stop() };
                            return Err(e.into());
                        }
                    };
                    let n_floats = frames_to_write * dev_ch;
                    let target_gain = volume_gain(session.viewer_volume());
                    let (s1, s2) = pcm_queue.as_slices();
                    let take1 = s1.len().min(n_floats);
                    let take2 = n_floats - take1;
                    match fmt.sample {
                        SampleFmt::F32 => {
                            let dst = unsafe { std::slice::from_raw_parts_mut(buf_ptr as *mut f32, n_floats) };
                            dst[..take1].copy_from_slice(&s1[..take1]);
                            if take2 > 0 {
                                dst[take1..n_floats].copy_from_slice(&s2[..take2]);
                            }
                            apply_gain_ramp(dst, dev_ch, fmt.rate, &mut cur_gain, target_gain);
                        }
                        SampleFmt::I16 => {
                            let dst = unsafe { std::slice::from_raw_parts_mut(buf_ptr as *mut i16, n_floats) };
                            let step = gain_step_15ms(fmt.rate);
                            let mut src = s1[..take1].iter().chain(&s2[..take2]);
                            for frame in dst.chunks_exact_mut(dev_ch) {
                                let g = next_gain(&mut cur_gain, target_gain, step);
                                for slot in frame {
                                    let s = (*src.next().unwrap_or(&0.0) * g).clamp(-1.0, 1.0);
                                    *slot = (s * 32767.0) as i16;
                                }
                            }
                        }
                        SampleFmt::I24 => {
                            let dst = unsafe { std::slice::from_raw_parts_mut(buf_ptr, n_floats * 3) };
                            let step = gain_step_15ms(fmt.rate);
                            let mut src = s1[..take1].iter().chain(&s2[..take2]);
                            for frame in dst.chunks_exact_mut(dev_ch * 3) {
                                let g = next_gain(&mut cur_gain, target_gain, step);
                                for tri in frame.chunks_exact_mut(3) {
                                    let s = (*src.next().unwrap_or(&0.0) * g).clamp(-1.0, 1.0);
                                    let q = (s * 8_388_607.0).round() as i32;
                                    let b = q.to_le_bytes();
                                    tri.copy_from_slice(&b[..3]);
                                }
                            }
                        }
                        SampleFmt::I32 => {
                            let dst = unsafe { std::slice::from_raw_parts_mut(buf_ptr as *mut i32, n_floats) };
                            let step = gain_step_15ms(fmt.rate);
                            let mut src = s1[..take1].iter().chain(&s2[..take2]);
                            for frame in dst.chunks_exact_mut(dev_ch) {
                                let g = next_gain(&mut cur_gain, target_gain, step);
                                for slot in frame {
                                    let s = (*src.next().unwrap_or(&0.0) * g).clamp(-1.0, 1.0);
                                    *slot = (s as f64 * 2_147_483_647.0).round() as i32;
                                }
                            }
                        }
                    }
                    pcm_queue.drain(..n_floats);
                    if let Err(e) = unsafe { render_client.ReleaseBuffer(frames_to_write as u32, 0) } {
                        if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                            break 'reopen;
                        }
                        let _ = unsafe { audio_client.Stop() };
                        return Err(e.into());
                    }
                } else if enabled && playout.is_primed() && padding == 0 && pcm_queue.is_empty() {
                    playout.arm_underrun();
                }

                device_changed = wait(&events, INFINITE)? == Some(0);
            }

            if stream_running {
                let _ = unsafe { audio_client.Stop() };
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn two_audio_sessions_wake_only_their_own_player() {
        use super::{Event, wait};
        use crate::audio::config::AudioSession;
        let (a, b) = (AudioSession::empty(), AudioSession::empty());
        let (ea, eb) = (Event::new().unwrap(), Event::new().unwrap());
        a.register_player_wake(&ea);
        b.register_player_wake(&eb);
        a.set_boss_muted(true);
        assert!(!a.playback_enabled() && b.playback_enabled());
        assert_eq!(wait(&[eb.handle(), ea.handle()], 0).unwrap(), Some(1));
        assert_eq!(wait(&[eb.handle()], 0).unwrap(), None);
        b.set_boss_muted(true);
        assert_eq!(wait(&[ea.handle(), eb.handle()], 0).unwrap(), Some(1));
    }

    use super::*;

    #[test]
    fn player_event_wakes_on_data_close_reset_and_stop() {
        let signal = super::super::PlayerSignal::new().unwrap();
        let handles = [signal.wake.handle()];
        let waker = Waker::from(signal.wake.clone());
        let mut cx = TaskContext::from_waker(&waker);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(rx.poll_recv(&mut cx).is_pending());
        tx.send(42).unwrap();
        assert_eq!(wait(&handles, 100).unwrap(), Some(0));
        assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(Some(42)));
        assert!(rx.poll_recv(&mut cx).is_pending());
        drop(tx);
        assert_eq!(wait(&handles, 100).unwrap(), Some(0));
        assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(None));
        signal.request_reset();
        assert_eq!(wait(&handles, 0).unwrap(), Some(0));
        assert!(signal.reset.swap(false, Ordering::Acquire));
        signal.request_stop();
        assert_eq!(wait(&handles, 0).unwrap(), Some(0));
        assert!(signal.stop.load(Ordering::Acquire));
    }

    #[test]
    fn host_volume_target_and_scalar_conversion() {
        assert_eq!(normalize_host_target(0), 0);
        assert_eq!(normalize_host_target(42), 42);
        assert_eq!(normalize_host_target(100), 100);
        assert_eq!(normalize_host_target(101), HOST_VOL_UNCHANGED);
        assert_eq!(normalize_host_target(HOST_VOL_UNCHANGED), HOST_VOL_UNCHANGED);

        assert_eq!(scalar_to_pct(-0.2), 0);
        assert_eq!(scalar_to_pct(0.0), 0);
        assert_eq!(scalar_to_pct(0.354), 35);
        assert_eq!(scalar_to_pct(0.356), 36);
        assert_eq!(scalar_to_pct(1.0), 100);
        assert_eq!(scalar_to_pct(1.5), 100);
        assert_eq!(scalar_to_pct(f32::NAN), 0);

        assert_eq!(pct_to_scalar(0), 0.0);
        assert!((pct_to_scalar(50) - 0.5).abs() < 1e-6);
        assert_eq!(pct_to_scalar(100), 1.0);
        assert_eq!(pct_to_scalar(200), 1.0);

        let st = CaptureState::new(false, 2, false);
        assert_eq!(st.host_volume.load(Ordering::Relaxed), HOST_VOL_UNCHANGED);
        let cmd_evt = st.cmd_evt.as_ref().expect("capture command wake event");
        assert_eq!(wait(&[cmd_evt.handle()], 0).unwrap(), None);
        st.notify();
        assert_eq!(wait(&[cmd_evt.handle()], 0).unwrap(), Some(0));
        assert_eq!(wait(&[cmd_evt.handle()], 0).unwrap(), None);
    }

    #[test]
    fn effective_lossless_rate_picks_min_of_endpoints() {
        assert_eq!(effective_lossless_rate(48_000, 192_000), 48_000);
        assert_eq!(effective_lossless_rate(192_000, 48_000), 48_000);
        assert_eq!(effective_lossless_rate(192_000, 192_000), 192_000);
        assert_eq!(effective_lossless_rate(48_000, 44_100), 44_100);
        assert_eq!(effective_lossless_rate(44_100, 48_000), 44_100);
        assert_eq!(effective_lossless_rate(88_200, 48_000), 48_000);
        assert_eq!(effective_lossless_rate(96_000, 0), 96_000);
    }

    #[test]
    fn process_loopback_retries_invalid_format_at_48khz() {
        let _com = ComGuard::init().unwrap();
        // Force WASAPI to reject the requested format regardless of the default device's rate.
        let event = Event::new().unwrap();
        let (_ac, fmt, align) = open_process_loopback(0, &event).unwrap();
        assert_eq!((fmt.rate, fmt.channels, align), (SAMPLE_RATE, 2, 8));
        let mut pcm = Vec::new();
        DownmixResampler::new().process_raw(&[0; 480 * 8], fmt, 44_100, 2, &mut pcm);
        assert_eq!(pcm.len(), 441 * 2);
    }

    #[test]
    fn process_loopback_opens_and_reads() {
        let _com = ComGuard::init().unwrap();
        let event = Event::new().unwrap();
        let res = open_process_loopback(48_000, &event);
        eprintln!("PROCESS_LOOPBACK_OPEN: {:?}", res.as_ref().map(|(_, f, a)| (*f, *a)));
        let (ac, _fmt, _align) = res.expect("open_process_loopback failed");
        let cap: IAudioCaptureClient = unsafe { ac.GetService() }.unwrap();
        unsafe { ac.Start() }.unwrap();
        let mut total_pkts = 0u32;
        let mut total_frames = 0u32;
        let mut silent_pkts = 0u32;
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            if wait(&[event.handle()], 50).unwrap().is_none() { continue; }
            while let Ok(sz) = unsafe { cap.GetNextPacketSize() } {
                if sz == 0 {
                    break;
                }
                let mut data = ptr::null_mut();
                let mut n = 0u32;
                let mut flags = 0u32;
                unsafe { cap.GetBuffer(&mut data, &mut n, &mut flags, None, None) }.unwrap();
                total_pkts += 1;
                total_frames += n;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    silent_pkts += 1;
                }
                unsafe { cap.ReleaseBuffer(n) }.unwrap();
            }
        }
        let _ = unsafe { ac.Stop() };
        eprintln!("PROCESS_LOOPBACK_READ: pkts={total_pkts} frames={total_frames} silent={silent_pkts}");
    }
}
