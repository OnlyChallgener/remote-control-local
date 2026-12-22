use super::*;
use windows::Win32::{Foundation::LUID, Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1}};

const ALL_HEVC: u8 = CAN_HEVC | CAN_HEVC444;

#[derive(Clone)]
pub(crate) struct AdapterHint {
    factory: IDXGIFactory1,
    luid: LUID,
    caps: u8,
}
pub(crate) type ViewerGpuCache = Arc<Mutex<Option<AdapterHint>>>;

pub(super) struct SelectedGpu {
    gpu: Gpu,
    pub(super) caps: u8,
}

/// Candidate construction is lazy: don't wake another GPU after reaching the ceiling.
fn best_gpu<T>(candidates: impl Iterator<Item = (T, u8)>, ceiling: u8) -> Option<(T, u8)> {
    let mut best = None;
    for (gpu, raw) in candidates {
        let caps = normalize_hevc_caps(raw & ceiling);
        if best.as_ref().is_none_or(|&(_, previous)| caps > previous) {
            best = Some((gpu, caps));
            if caps == ceiling { break; }
        }
    }
    best
}

pub(super) fn select_gpu(limit: Option<u8>, cache: Option<&ViewerGpuCache>, exclude: &[LUID]) -> Result<SelectedGpu> {
    let ceiling = normalize_hevc_caps(limit.unwrap_or(ALL_HEVC));
    // Only an uncapped lobby launch can reuse the globally best adapter: a
    // lower ceiling can change which DXGI-first candidate wins a tie.
    let cache = cache.filter(|_| ceiling == ALL_HEVC && exclude.is_empty());
    let hint = cache.and_then(|c| c.lock().unwrap().clone());
    if let Some(hint) = hint && unsafe { hint.factory.IsCurrent().as_bool() }
        && let Ok(gpu) = Gpu::by_luid(&hint.factory, hint.luid)
    {
        return Ok(SelectedGpu { gpu, caps: hint.caps });
    }
    if let Some(cache) = cache { *cache.lock().unwrap() = None; }
    if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let candidates = Gpu::hardware_adapters(&factory).filter(|(id, _)| !exclude.contains(id)).filter_map(|(_, a)| {
            let gpu = Gpu::new(a).map_err(|e| log!("viewer adapter unavailable: {e:#}")).ok()?;
            let bits = if ceiling == 0 { 0 } else { Decoder::probe_hevc_caps(&gpu.device).unwrap_or(0) };
            gpu.device_removed_reason().is_none().then_some((gpu, bits))
        });
        if let Some((gpu, caps)) = best_gpu(candidates, ceiling) {
            if let Some(cache) = cache && caps != 0 {
                *cache.lock().unwrap() = Some(AdapterHint { factory, luid: gpu.luid, caps });
            }
            return Ok(SelectedGpu { gpu, caps });
        }
    }
    Ok(SelectedGpu { gpu: Gpu::warp()?, caps: 0 })
}

pub(crate) fn warm_gpu_cache(cache: &ViewerGpuCache) -> Result<()> {
    mf::init_thread()?;
    select_gpu(None, Some(cache), &[]).map(drop)
}

fn tighten_caps(caps: &watch::Sender<u8>, available: u8) {
    caps.send_if_modified(|bits| {
        let next = (*bits & !ALL_HEVC) | normalize_hevc_caps(*bits & available);
        if next == *bits { false } else { *bits = next; true }
    });
}


#[cfg(windows)]
enum Show {
    Shown,
    Skipped,
    Closed,
}

#[cfg(windows)]
enum FrameCandidate {
    Picture(DecodedFrame),
    InvalidDimensions { epoch: u32 },
}

#[cfg(windows)]
struct DecodedFrame {
    pic: Picture,
    size: (u32, u32),
    complete_at: Instant,
    host_us: u32,
    frame: u32,
}

#[cfg(windows)]
/// Presents; `Show::Closed` when the window is already gone (closing), which is not an error.
fn show(pres: &mut Presenter, gpu: &Gpu, p: &Picture, size: (u32, u32), hwnd: HWND) -> Result<Show> {
    match pres.present(gpu, p, size) {
        Ok(Some(())) => Ok(Show::Shown),
        Ok(None) => Ok(Show::Skipped),
        Err(_) if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)) }.as_bool() => Ok(Show::Closed),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
const MAX_DECODER_INIT_FAILS: u32 = 10;
#[cfg(windows)]
const MAX_HW_DECODE_FAILS: u32 = 5;

#[cfg(windows)]
#[derive(Default)]
struct DecodeState {
    // A transform that buffered input can return pixels from that input on a
    // later decode. Don't credit such output to a key in a different chain.
    buffered_chain: Option<(u64, u32)>,
    reader: u64,
    empty_keys: u32,
    prefer_software: bool,
    reject_444: bool,
    use_warp: bool,
    discard_picture: bool,
    hw_decode_fails: u32,
    init_fails: u32,
    hw_device_losses: u32,
    needs_rebuild: bool,
    exclude_current_adapter: bool,
}

#[cfg(windows)]
impl DecodeState {
    fn present_failed(&mut self, gpu: &Gpu, err: anyhow::Error, caps: &watch::Sender<u8>) -> Result<()> {
        use windows::Win32::{Foundation::{E_NOINTERFACE, E_NOTIMPL},
            Graphics::Dxgi::{DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_UNSUPPORTED}};
        let hr = err.downcast_ref::<windows::core::Error>().map(|e| e.code());
        if !matches!(hr, Some(DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DEVICE_HUNG))
            && gpu.device_removed_reason().is_none()
        {
            if err.is::<crate::decode::AyuvUnavailable>() {
                self.downgrade(caps, true);
                return Ok(());
            }
            if gpu.is_warp || !matches!(hr, Some(DXGI_ERROR_UNSUPPORTED | E_NOINTERFACE | E_NOTIMPL)) {
                return Err(err);
            }
            self.exclude_current_adapter = true;
        }
        log!("presentation failed ({err:#}); rebuilding renderer (WARP: {})", self.use_warp);
        self.needs_rebuild = true;
        Ok(())
    }

    fn begin_batch(&mut self, reader: u64) {
        if self.reader != reader {
            self.reader = reader;
            self.empty_keys = 0;
            self.hw_decode_fails = 0;
        }
    }

    fn empty_key(&mut self, caps: &watch::Sender<u8>, hevc444: bool) {
        self.empty_keys += 1;
        if self.empty_keys >= MAX_HW_DECODE_FAILS && !self.prefer_software {
            self.empty_keys = 0;
            self.downgrade(caps, hevc444);
        }
    }

    fn note_decode_ok(&mut self) {
        self.empty_keys = 0;
        self.init_fails = 0;
        self.hw_decode_fails = 0;
    }

    /// Retain hardware HEVC 4:2:0 when only the 4:4:4 profile failed.
    fn downgrade(&mut self, caps: &watch::Sender<u8>, failed_hevc444: bool) {
        self.hw_decode_fails = 0;
        if failed_hevc444 {
            self.discard_picture = true;
            if !self.reject_444 { log!("decoder fallback: requesting HEVC 4:2:0"); }
            self.reject_444 = true;
            tighten_caps(caps, CAN_HEVC);
        } else {
            self.prefer_software = true;
            require_h264(caps);
            log!("decoder fallback: switching to software H.264");
        }
    }

    fn note_decode_err(&mut self, caps: &watch::Sender<u8>, hevc444: bool) -> bool {
        if self.prefer_software {
            return false;
        }
        self.hw_decode_fails += 1;
        if self.hw_decode_fails >= MAX_HW_DECODE_FAILS {
            self.downgrade(caps, hevc444);
            true
        } else {
            false
        }
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn decode_batch(
    batch: &mut Vec<Delivered>,
    feedback: &crate::video_rx::BatchFeedback,
    sh: &Shared,
    gpu: &Gpu,
    pres: &mut Option<Presenter>,
    dec: &mut Option<(Decoder, (u32, u32), Codec, bool)>,
    last_size: Option<(u32, u32)>,
    state: &mut DecodeState,
) -> Option<FrameCandidate> {
    // FrameQueue::take_wait_into drains a whole batch; a keyframe, if present, is first.
    let mut newest = None;
    if state.reader != feedback.generation {
        *dec = None;
        state.buffered_chain = None;
        state.begin_batch(feedback.generation);
    }
    for f in batch.drain(..) {
        let size = (f.header.width as u32, f.header.height as u32);
        // Datagrams from the previous codec may arrive after SetCodec.
        if f.header.hevc && (*sh.caps.borrow() & CAN_HEVC == 0 || (f.header.yuv444 && state.reject_444)) {
            // A key in flight at a codec change still needs to release its epoch.
            if f.header.key {
                feedback.send(rc_viewer::video_rx::RxEvent::KeyNoOutput { epoch: f.epoch, frame: f.frame });
            }
            continue;
        }
        if size.0 == 0 || size.1 == 0 {
            sh.render.lock().unwrap().errors += 1;
            newest = Some(FrameCandidate::InvalidDimensions { epoch: f.epoch });
            continue;
        }
        let codec = if f.header.hevc { Codec::Hevc } else { Codec::H264 };
        let chain = (feedback.generation, f.epoch);
        if f.header.key && state.buffered_chain.is_some_and(|previous| previous != chain) {
            *dec = None;
            state.buffered_chain = None;
        }
        if dec.as_ref().is_none_or(|d| d.1 != size || d.2 != codec || d.3 != f.header.yuv444) {
            if !f.header.key {
                feedback.send(rc_viewer::video_rx::RxEvent::InvalidFrame { epoch: f.epoch });
                continue;
            }
            if let Some(reason) = gpu.device_removed_reason() {
                log!("GPU device lost before decoder init ({reason}); rebuilding renderer");
                state.needs_rebuild = true;
                break;
            }
            *dec = None;
            if let Some(p) = pres.as_mut() {
                p.clear_cache();
            }
            let created = if state.prefer_software {
                Decoder::new_software(gpu, size.0, size.1, codec)
            } else {
                match Decoder::for_stream(&gpu.device, size.0, size.1, codec, f.header.hevc && f.header.yuv444) {
                    Ok(d) => Ok(d),
                    Err(hw_err) => {
                        if let Some(reason) = gpu.device_removed_reason() {
                            log!("decoder init ({}x{} {codec:?}) failed on lost device ({reason}): {hw_err:#}; rebuilding renderer", size.0, size.1);
                            state.needs_rebuild = true;
                            break;
                        }
                        log!(
                            "hardware decoder init ({}x{} {codec:?}) failed: {hw_err:#}",
                            size.0,
                            size.1
                        );
                        state.downgrade(&sh.caps, f.header.hevc && f.header.yuv444);
                        if f.header.hevc {
                            feedback.send(rc_viewer::video_rx::RxEvent::DecodeFailed { epoch: f.epoch, frame: f.frame });
                            break;
                        }
                        Decoder::new_software(gpu, size.0, size.1, Codec::H264)
                            .map_err(|e| e.context(format!("hardware: {hw_err:#}; software")))
                    }
                }
            };
            match created {
                Ok(d) => {
                    state.init_fails = 0;
                    *dec = Some((d, size, codec, f.header.yuv444));
                    if last_size.is_some_and(|l| l != size) {
                        log!("stream now {}x{}", size.0, size.1);
                    }
                    window::set_stream(size);
                }
                Err(e) => {
                    state.init_fails += 1;
                    log!("decoder init ({}x{} {codec:?}, attempt {}/{}): {e:#}", size.0, size.1, state.init_fails, MAX_DECODER_INIT_FAILS);
                    sh.render.lock().unwrap().errors += 1;
                    if gpu.device_removed_reason().is_some() {
                        state.needs_rebuild = true;
                        break;
                    }
                    if state.init_fails >= MAX_DECODER_INIT_FAILS {
                        break;
                    }
                    feedback.send(rc_viewer::video_rx::RxEvent::DecodeFailed { epoch: f.epoch, frame: f.frame });
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
            }
        }
        let t0 = Instant::now();
        let r = dec.as_mut().expect("created above").0.decode(&f.data);
        match r {
            Ok(Some(pic)) => {
                if !crate::present::valid_visible_frame(size, &pic.desc) {
                    sh.render.lock().unwrap().errors += 1;
                    newest = Some(FrameCandidate::InvalidDimensions { epoch: f.epoch });
                    // The presentation loop requests a clean epoch for the
                    // rejected candidate; never ACK an unusable key.
                    continue;
                }
                state.note_decode_ok();
                if f.header.key {
                    feedback.send(rc_viewer::video_rx::RxEvent::KeyDecoded { epoch: f.epoch, frame: f.frame });
                }
                crate::trace::mark(f.frame, "decoded", None);
                let mut rs = sh.render.lock().unwrap();
                rs.decoded += 1;
                rs.decode_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                newest = Some(FrameCandidate::Picture(DecodedFrame {
                    pic, size, complete_at: f.complete_at, host_us: f.header.host_us, frame: f.frame,
                }));
            }
            Ok(None) => {
                state.buffered_chain = Some(chain);
                if f.header.key {
                    state.empty_key(&sh.caps, f.header.hevc && f.header.yuv444);
                    feedback.send(rc_viewer::video_rx::RxEvent::KeyNoOutput { epoch: f.epoch, frame: f.frame });
                }
            }
            Err(e) => {
                log!("decode: {e:#}");
                sh.render.lock().unwrap().errors += 1;
                *dec = None;
                if let Some(p) = pres.as_mut() {
                    p.clear_cache();
                }
                if gpu.device_removed_reason().is_some() {
                    state.needs_rebuild = true;
                    break;
                }
                feedback.send(rc_viewer::video_rx::RxEvent::DecodeFailed { epoch: f.epoch, frame: f.frame });
                if e.is::<crate::decode::AyuvUnavailable>() {
                    state.downgrade(&sh.caps, true);
                    break;
                }
                if state.prefer_software && f.header.key {
                    state.empty_key(&sh.caps, false);
                } else {
                    state.note_decode_err(&sh.caps, f.header.hevc && f.header.yuv444);
                }
                // Discard dependent frames from the rejected chain.
                break;
            }
        }
    }
    newest
}

#[cfg(windows)]
fn build_renderer(hwnd: HWND, warp_only: bool, mut initial: Option<SelectedGpu>, ceiling: u8, exclude: &mut Vec<LUID>) -> Result<(SelectedGpu, Presenter)> {
    loop {
        let selected = if warp_only {
            SelectedGpu { gpu: Gpu::warp()?, caps: 0 }
        } else if let Some(selected) = initial.take() {
            selected
        } else {
            select_gpu(Some(ceiling), None, exclude)?
        };
        let gpu = &selected.gpu;
        let result = match gpu.device_removed_reason() {
            Some(e) => Err(e.into()),
            None => Presenter::new(gpu, hwnd),
        };
        match result {
            Ok(p) => return Ok((selected, p)),
            Err(e) if gpu.is_warp => return Err(e),
            Err(e) => {
                log!("renderer unavailable on {} ({e:#}); selecting another adapter", gpu.name);
                exclude.push(gpu.luid);
            }
        }
    }
}

/// The renderer stays on its own OS thread: its D3D context and swap chain never cross apartments.
pub(super) struct EarlyRender {
    h264_only: bool,
    probed: std::sync::mpsc::Receiver<Result<u8>>,
    start: std::sync::mpsc::Sender<(Arc<Shared>, Arc<FrameQueue>)>,
    worker: std::thread::JoinHandle<()>,
}

impl EarlyRender {
    pub fn start(window: window::ViewerWindowHandle, hint: Option<u8>, cache: Option<ViewerGpuCache>) -> Result<Self> {
        let (caps, probed) = std::sync::mpsc::channel();
        let (start, wait) = std::sync::mpsc::channel::<(Arc<Shared>, Arc<FrameQueue>)>();
        let worker = std::thread::Builder::new().name("viewer-render".into()).spawn(crate::session_log::worker(move || {
            let selected = mf::init_thread().map_err(anyhow::Error::from).and_then(|()| select_gpu(hint, cache.as_ref(), &[]));
            let ceiling = selected.as_ref().map_or(0, |s| s.caps);
            let _ = caps.send(selected.as_ref().map(|s| s.caps).map_err(|e| anyhow!("{e:#}")));
            crate::torgb::precompile();
            let mut excluded = Vec::new();
            let renderer = window.ready().and_then(|()| build_renderer(window.picture(), false, selected.ok(), ceiling, &mut excluded));
            let Ok((sh, frames)) = wait.recv() else { return };
            let result = renderer.and_then(|(selected, presenter)| render_ready(&sh, frames, window.picture(), selected, presenter, excluded));
            if let Err(e) = result { super::session::render_error(&sh, e); }
        }))?;
        Ok(Self { h264_only: hint.is_some_and(|c| normalize_hevc_caps(c) == 0), probed, start, worker })
    }

    pub fn caps(&mut self) -> (Result<u8>, Duration) {
        if self.h264_only { return (Ok(0), Duration::ZERO); }
        match self.probed.try_recv() {
            Ok(caps) => (caps, Duration::ZERO),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                let t = Instant::now();
                let caps = self.probed.recv().unwrap_or_else(|_| Err(anyhow!("HEVC probe stopped")));
                (caps, t.elapsed())
            }
            Err(_) => (Err(anyhow!("HEVC probe stopped")), Duration::ZERO),
        }
    }

    pub fn attach(self, sh: Arc<Shared>, frames: Arc<FrameQueue>) -> Result<std::thread::JoinHandle<()>> {
        self.start.send((sh, frames)).map_err(|_| anyhow!("render worker stopped"))?;
        Ok(self.worker)
    }
}

#[cfg(windows)]
/// Decodes every frame (delta frames depend on each other) and presents the newest.
pub(super) fn render_loop(
    sh: &Shared,
    frames: Arc<FrameQueue>,
    hwnd: HWND,
    initial_gpu: super::connection::InitialGpu,
    precompile: std::thread::JoinHandle<()>,
) -> Result<()> {
    mf::init_thread()?;
    let _ = precompile.join();
    let mut excluded = Vec::new();
    let ceiling = normalize_hevc_caps(*sh.caps.borrow());
    let (selected, presenter) = build_renderer(hwnd, false, initial_gpu.take(), ceiling, &mut excluded)?;
    render_ready(sh, frames, hwnd, selected, presenter, excluded)
}

fn render_ready(sh: &Shared, frames: Arc<FrameQueue>, hwnd: HWND, selected: SelectedGpu, presenter: Presenter, mut excluded: Vec<LUID>) -> Result<()> {
    tighten_caps(&sh.caps, selected.caps);
    let mut gpu = selected.gpu;
    let mut pres = Some(presenter);
    log!("decoding on {}", gpu.name);
    let mut dstate = DecodeState { reject_444: *sh.caps.borrow() & CAN_HEVC444 == 0, ..Default::default() };
    if gpu.is_warp {
        require_h264(&sh.caps);
        dstate.prefer_software = true;
        dstate.use_warp = true;
    }
    let mut dec: Option<(Decoder, (u32, u32), Codec, bool)> = None;
    let mut last: Option<(Picture, (u32, u32))> = None;
    let mut last_shown: Option<Instant> = None;
    let mut last_key_req: Option<Instant> = None;
    let mut pending_present = false;
    const MINIMIZE_THROTTLE_AFTER: Duration = Duration::from_secs(2);
    const MINIMIZE_THROTTLE_FPS: u8 = 5;
    let mut was_minimized = false;
    let mut minimized_since: Option<Instant> = None;
    let mut throttled = false;
    let mut was_reconnecting = false;
    let detached = window::detached();
    let current_epoch = || if detached { local().picture_epoch.load(Ordering::Acquire) } else { 0 };
    let mut epoch = 0;
    let mut blank_pending = false;
    let mut batch = Vec::new();
    let mut more = Vec::new();
    while !sh.quit.load(Ordering::Relaxed) {
        if dstate.prefer_software && dstate.empty_keys >= MAX_HW_DECODE_FAILS {
            if frames.is_current(dstate.reader) && !sh.reconnecting.load(Ordering::Acquire) {
                bail!("{}", tr("视频解码器连续未输出关键帧", "Video decoder repeatedly produced no keyframe image"));
            }
            dstate.empty_keys = 0;
        }
        if std::mem::take(&mut dstate.discard_picture) {
            dec = None;
            last = None;
            pending_present = false;
            *sh.last_picture.lock().unwrap() = None;
            // The failed batch already scheduled recovery on its own reader.
            pres.as_mut().expect("present above").clear_cache();
        }
        let now = current_epoch();
        if epoch != now {
            epoch = now;
            dec = None;
            last = None;
            pending_present = false;
            last_shown = None;
            *sh.last_picture.lock().unwrap() = None;
            if let Some(p) = pres.as_mut() {
                p.clear_cache();
            }
            blank_pending = true;
            if epoch & 1 == 0 {
                last_key_req = None;
                maybe_request_key(sh, &mut last_key_req, Instant::now());
            }
        }
        if dstate.needs_rebuild {
            dec = None;
            last = None;
            pending_present = false;
            dstate.needs_rebuild = false;
            let exclude_now = std::mem::take(&mut dstate.exclude_current_adapter);
            if !gpu.is_warp {
                dstate.hw_device_losses += 1;
                if exclude_now || dstate.hw_device_losses >= 2 {
                    excluded.push(gpu.luid);
                    dstate.hw_device_losses = 0;
                }
            }
            // DXGI allows only one flip-model swap chain per HWND.
            drop(pres.take());
            let ceiling = normalize_hevc_caps(*sh.caps.borrow());
            let (next, presenter) = build_renderer(hwnd, dstate.use_warp, None, ceiling, &mut excluded)?;
            tighten_caps(&sh.caps, next.caps);
            dstate.reject_444 |= next.caps & CAN_HEVC444 == 0;
            gpu = next.gpu;
            pres = Some(presenter);
            dstate.use_warp = gpu.is_warp;
            dstate.prefer_software |= gpu.is_warp;
            if dstate.prefer_software { require_h264(&sh.caps); }
            maybe_request_key(sh, &mut last_key_req, Instant::now());
            continue;
        }
        if dstate.init_fails >= MAX_DECODER_INIT_FAILS {
            if !dstate.use_warp {
                log!("decoder failed {MAX_DECODER_INIT_FAILS} times; retrying with WARP + software decoding");
                dstate.prefer_software = true;
                dstate.use_warp = true;
                dstate.init_fails = 0;
                dstate.needs_rebuild = true;
                continue;
            }
            let why = tr(
                "本机视频解码失败，请更新显卡驱动后重试",
                "Video decoding failed on this PC; please update your graphics driver",
            );
            log!("fatal: decoder failed {MAX_DECODER_INIT_FAILS} times even on WARP; closing session");
            closed_status(why.to_owned());
            crate::toolbar::closed(why);
            sh.quit.store(true, Ordering::Relaxed);
            std::thread::sleep(CLOSED_NOTICE);
            window::close();
            break;
        }
        if blank_pending {
            match pres.as_mut().expect("present above").blank(&gpu) {
                Ok(shown) => blank_pending = !shown,
                Err(e) => {
                    dstate.present_failed(&gpu, e, &sh.caps)?;
                    continue;
                }
            }
        }
        if let Some((p, s)) = &last
            && let Some(path) = sh.shot.lock().unwrap().take()
        {
            let _ = with_current_picture(detached, epoch, || {
                let r = crate::snapshot::save_bmp(&gpu, p, *s, &path);
                log!("shot {}: {r:?}", path.display());
            });
        }
        let Some(feedback) = frames.take_with_feedback(Duration::from_millis(50), &mut batch) else {
            break;
        };
        if epoch & 1 != 0 || current_epoch() != epoch {
            continue;
        }
        let reconnecting = sh.reconnecting.load(Ordering::Relaxed);
        let minimized = is_minimized(hwnd);
        if was_minimized && !minimized && last.is_some() {
            pending_present = true;
        }
        was_minimized = minimized;
        if minimized {
            // Time spent minimized is no gap in the picture.
            last_shown = None;
            let since = *minimized_since.get_or_insert_with(Instant::now);
            if !throttled && since.elapsed() >= MINIMIZE_THROTTLE_AFTER {
                throttled = true;
                let _ = sh.ctrl.send(Msg::Throttle { fps: MINIMIZE_THROTTLE_FPS });
            } else if throttled && was_reconnecting && !reconnecting {
                let _ = sh.ctrl.send(Msg::Throttle { fps: MINIMIZE_THROTTLE_FPS });
            }
        } else {
            minimized_since = None;
            if throttled {
                throttled = false;
                let _ = sh.ctrl.send(Msg::Throttle { fps: 0 });
            }
        }
        was_reconnecting = reconnecting;

        let mut newest = None;
        if !batch.is_empty() {
            newest = decode_batch(
                &mut batch,
                &feedback,
                sh,
                &gpu,
                &mut pres,
                &mut dec,
                last.as_ref().map(|l| l.1),
                &mut dstate,
            );
            if dstate.needs_rebuild || dstate.discard_picture || dstate.init_fails >= MAX_DECODER_INIT_FAILS {
                continue;
            }
        }

        let mut shown = false;
        if let Some(FrameCandidate::InvalidDimensions { epoch: rejected }) = newest {
            // Keep the last screen image, but don't republish its old hit
            // target on idle redraw. The next valid frame restores input.
            with_current_picture(detached, epoch, || crate::view_scale::unpublish(hwnd));
            last = None;
            pending_present = false;
            *sh.last_picture.lock().unwrap() = None;
            feedback.send(rc_viewer::video_rx::RxEvent::InvalidFrame { epoch: rejected });
            continue;
        }
        if let Some(FrameCandidate::Picture(mut f)) = newest {
            // Video may beat the recovery hint on the independent control stream.
            // Keep the fresh frame pending even if the desktop becomes idle.
            if minimized || window::no_display() {
                last = Some((f.pic, f.size));
                pending_present = true;
                continue;
            }
            if !pres.as_mut().expect("present above").wait_ready(100) {
                last = Some((f.pic, f.size));
                pending_present = true;
                continue;
            }
            // Swapchain is ready now; drain any newer frames that arrived during the wait.
            if let Some(more_feedback) = frames.take_with_feedback(Duration::ZERO, &mut more)
                && !more.is_empty()
                && let Some(n) = decode_batch(
                    &mut more,
                    &more_feedback,
                    sh,
                    &gpu,
                    &mut pres,
                    &mut dec,
                    last.as_ref().map(|l| l.1),
                    &mut dstate,
                )
            {
                match n {
                    FrameCandidate::Picture(n) => f = n,
                    FrameCandidate::InvalidDimensions { epoch: rejected } => {
                        with_current_picture(detached, epoch, || crate::view_scale::unpublish(hwnd));
                        last = None;
                        pending_present = false;
                        *sh.last_picture.lock().unwrap() = None;
                        more_feedback.send(rc_viewer::video_rx::RxEvent::InvalidFrame { epoch: rejected });
                        continue;
                    }
                }
            }
            if dstate.needs_rebuild || dstate.discard_picture || dstate.init_fails >= MAX_DECODER_INIT_FAILS {
                continue;
            }
            let Some(result) = with_current_picture(detached, epoch, || {
                show(pres.as_mut().expect("present above"), &gpu, &f.pic, f.size, hwnd)
            }) else { continue };
            match result {
                Ok(Show::Shown) => {
                    dstate.hw_device_losses = 0;
                    blank_pending = false;
                    shown = true;
                    pending_present = false;
                    crate::trace::mark(f.frame, "shown", None);
                    let mut rs = sh.render.lock().unwrap();
                    rs.presented += 1;
                    rs.local_ms.push(f.complete_at.elapsed().as_secs_f64() * 1000.0);
                    rs.host_ms.push(f.host_us as f64 / 1000.0);
                    if let Some(t) = last_shown {
                        rs.max_gap_ms = rs.max_gap_ms.max(t.elapsed().as_secs_f64() * 1000.0);
                    }
                    last_shown = Some(Instant::now());
                    *sh.last_picture.lock().unwrap() = last_shown;
                }
                Ok(Show::Skipped) => {
                    pending_present = true;
                }
                Ok(Show::Closed) => break,
                Err(e) => {
                    sh.render.lock().unwrap().errors += 1;
                    dstate.present_failed(&gpu, e, &sh.caps)?;
                    continue;
                }
            }
            last = Some((f.pic, f.size));
        } else if !minimized && !window::no_display()
            && let Some((p, s)) = &last
            && (pending_present || pres.as_ref().is_some_and(Presenter::resized) || window::take_host_cursor_dirty())
        {
            let Some(result) = with_current_picture(detached, epoch, || {
                show(pres.as_mut().expect("present above"), &gpu, p, *s, hwnd)
            }) else { continue };
            match result {
                Ok(Show::Shown) => {
                    dstate.hw_device_losses = 0;
                    blank_pending = false;
                    shown = true;
                    if pending_present {
                        sh.render.lock().unwrap().presented += 1;
                    }
                    pending_present = false;
                }
                Ok(Show::Skipped) => {
                    pending_present = true;
                }
                Ok(Show::Closed) => break,
                Err(e) => {
                    dstate.present_failed(&gpu, e, &sh.caps)?;
                }
            }
        }
        note_first_present(shown, &sh.first_present, || {
            window::mark_frame_shown();
            sh.on_first_frame(frames.first_idr_at());
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_selection_short_circuits_by_single_device_caps() {
        let full = CAN_HEVC | CAN_HEVC444;
        let cases: &[(&[Option<u8>], u8, Option<(usize, u8)>, usize)] = &[
            (&[Some(full), Some(full)], full, Some((0, full)), 1),
            (&[Some(CAN_HEVC), Some(full)], full, Some((1, full)), 2),
            (&[Some(0), Some(CAN_HEVC)], full, Some((1, CAN_HEVC)), 2),
            (&[Some(CAN_HEVC), Some(CAN_HEVC)], full, Some((0, CAN_HEVC)), 2),
            (&[None, Some(full)], full, Some((1, full)), 2),
            (&[None, None], full, None, 2),
            (&[Some(CAN_HEVC), Some(full)], 0, Some((0, 0)), 1),
            (&[Some(0)], full, Some((0, 0)), 1),
            (&[Some(full)], CAN_HEVC, Some((0, CAN_HEVC)), 1),
            (&[Some(CAN_HEVC444)], full, Some((0, 0)), 1),
        ];
        for &(cards, ceiling, expected, count) in cases {
            let mut opened = 0;
            let candidates = cards.iter().enumerate().filter_map(|(i, c)| { opened += 1; c.map(|bits| (i, bits)) });
            assert_eq!(best_gpu(candidates, ceiling), expected);
            assert_eq!(opened, count);
        }
    }

    // Generated once from a synthetic 128x128 constant Y/U/V = 81/90/240 frame.
    // Raw Annex B VPS/SPS/PPS/IDR; the program and test have no external codec dependency.
    #[test]
    #[ignore = "requires a local DXVA Main444 device and HEVC MFT"]
    fn real_rext_idr_is_ayuv_or_profile_rejection() -> Result<()> {
        let au: &[u8] = &[
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00,
            0x9e, 0x28, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e, 0xba, 0x02, 0x40, 0x00, 0x00, 0x00, 0x01, 0x42,
            0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9e, 0x28, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e,
            0x90, 0x02, 0x04, 0x04, 0x0b, 0x2d, 0xd4, 0x92, 0x65, 0x73, 0x40, 0x40, 0x00, 0x00, 0x03, 0x00,
            0x40, 0x00, 0x00, 0x06, 0x42, 0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xc1, 0x72, 0x86, 0x0c, 0x02,
            0x24, 0x00, 0x00, 0x01, 0x28, 0x01, 0xaf, 0x78, 0xeb, 0x02, 0x01, 0xff, 0xed, 0xd1, 0xff, 0xf6,
            0x93, 0xe9, 0x7b, 0x61, 0xad, 0x45, 0x46, 0x11, 0xee, 0x49, 0x6e, 0xe0, 0x0e, 0x80, 0x5d, 0x40,
        ];
        mf::init_thread()?;
        let selected = select_gpu(None, None, &[])?;
        anyhow::ensure!(selected.caps & CAN_HEVC444 != 0, "no local Main444 device");
        let gpu = selected.gpu;
        let mut dec = Decoder::for_stream(&gpu.device, 128, 128, Codec::Hevc, true)?;
        for _ in 0..16 {
            match dec.decode(au) {
                Ok(Some(pic)) => {
                    assert!(pic.is_ayuv());
                    eprintln!("real Main444 IDR: {} {:?} AYUV array={} slice={} bind={:#x}",
                        gpu.name, gpu.luid, pic.desc.ArraySize, pic.slice, pic.desc.BindFlags);
                    verify_red_picture(&gpu, pic)?;
                    return Ok(());
                }
                Err(e) if e.is::<crate::decode::AyuvUnavailable>() => {
                    eprintln!("real Main444 IDR: {} {:?} rejected 444 only: {e:#}", gpu.name, gpu.luid);
                    return Ok(());
                }
                Err(e) => return Err(e),
                Ok(None) => {}
            }
        }
        bail!("MFT neither emitted a picture nor rejected the profile")
    }

    fn verify_red_picture(gpu: &Gpu, pic: Picture) -> Result<()> {
        use windows::Win32::{Foundation::RECT, Graphics::{Direct3D11::*, Dxgi::Common::*}};
        let rt = D3D11_TEXTURE2D_DESC {
            Width: 128, Height: 128, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default()
        };
        use anyhow::Context;
        let texture = |desc: &D3D11_TEXTURE2D_DESC| -> Result<ID3D11Texture2D> {
            let mut out = None;
            unsafe { gpu.device.CreateTexture2D(desc, None, Some(&mut out)) }.with_context(|| format!("test texture {desc:?}"))?;
            Ok(out.expect("created texture"))
        };
        let target = texture(&rt)?;
        let staging = texture(&D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            BindFlags: 0, ..rt })?;
        let mut rtv = None;
        unsafe { gpu.device.CreateRenderTargetView(&target, None, Some(&mut rtv)) }?;
        let dest = RECT { right: 128, bottom: 128, ..Default::default() };
        let rtv = rtv.expect("created RTV");
        let array = texture(&D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_DEFAULT, CPUAccessFlags: 0, BindFlags: D3D11_BIND_DECODER.0 as u32,
            ArraySize: 2, MiscFlags: 0, ..pic.desc })?;
        unsafe { gpu.ctx.CopySubresourceRegion(&array, 1, 0, 0, 0, &pic.tex, pic.slice, None) };
        let shader = crate::torgb::ToRgb::can_sample_ayuv(&gpu.device);
        let mut rgb = shader.then(|| crate::torgb::ToRgb::new(gpu)).transpose()?;
        for (label, frame) in [("MFT", pic), ("non-SRV AYUV slice 1", Picture::new(array, 1, None))] {
            unsafe { gpu.ctx.ClearRenderTargetView(&rtv, &[0.0; 4]) };
            if let Some(rgb) = &mut rgb {
                rgb.draw(gpu, &frame, (128, 128), &rtv, dest).with_context(|| format!("{label} AYUV shader"))?;
            } else {
                crate::vp::Vp::new(gpu, (128, 128), (128, 128), crate::vp::YUV_709, crate::vp::RGB_FULL)?
                    .blt(&frame.tex, frame.slice, &target, dest)?;
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            let pixel = unsafe {
                gpu.ctx.CopyResource(&staging, &target);
                gpu.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pixel = std::ptr::read_unaligned(mapped.pData.cast::<[u8; 4]>());
                gpu.ctx.Unmap(&staging, 0);
                pixel
            };
            eprintln!("{label}: {} BGRA={pixel:?}", if shader { "shader" } else { "VP" });
            assert!(pixel[2] > 210 && pixel[1] < 48 && pixel[0] < 40, "{label}: expected red");
        }
        Ok(())
    }

    #[test]
    fn replacement_adapter_only_withdraws_codec_bits() {
        let other = crate::proto::CAN_LOCK_KEYS;
        let (caps, mut rx) = watch::channel(other | ALL_HEVC);
        tighten_caps(&caps, CAN_HEVC);
        assert_eq!(*rx.borrow_and_update(), other | CAN_HEVC);
        tighten_caps(&caps, ALL_HEVC);
        assert!(!rx.has_changed().unwrap());
        tighten_caps(&caps, 0);
        assert_eq!(*rx.borrow_and_update(), other);
    }

    #[test]
    fn local_adapter_probe_matches_the_opened_device() -> Result<()> {
        mf::init_thread()?;
        let cache = ViewerGpuCache::default();
        let selected = select_gpu(None, Some(&cache), &[])?;
        let gpu = selected.gpu;
        let actual = if gpu.is_warp { 0 } else { Decoder::probe_hevc_caps(&gpu.device).unwrap_or(0) };
        assert_eq!(selected.caps, actual);
        eprintln!("viewer DXGI selection: {}, LUID {:?}, caps={actual:#x}, warp={}", gpu.name, gpu.luid, gpu.is_warp);
        if actual != 0 {
            let cached = select_gpu(None, Some(&cache), &[])?;
            assert_eq!(cached.gpu.luid, gpu.luid);
            assert_eq!(cached.caps, actual);
        }
        Ok(())
    }

    #[test]
    fn decoder_fallback_loses_only_the_failed_profile() {
        let keep = crate::proto::CAN_LOCK_KEYS;
        let (caps, mut rx) = watch::channel(keep | CAN_HEVC | CAN_HEVC444);
        let mut state = DecodeState::default();
        state.downgrade(&caps, true);
        assert!(state.reject_444 && !state.prefer_software);
        assert_eq!(*rx.borrow_and_update(), keep | CAN_HEVC);
        state.downgrade(&caps, true);
        assert!(!state.prefer_software);
        assert_eq!(*rx.borrow(), keep | CAN_HEVC);
        assert!(!rx.has_changed().unwrap());
        for _ in 1..MAX_HW_DECODE_FAILS { assert!(!state.note_decode_err(&caps, false)); }
        assert!(state.note_decode_err(&caps, false));
        assert!(state.prefer_software);
        assert_eq!(*rx.borrow_and_update(), keep);
        assert!(!state.note_decode_err(&caps, false));
        assert!(!rx.has_changed().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn empty_keys_reset_on_picture_or_reader_and_bound_software_retries() {
        let (caps, _rx) = watch::channel(CAN_HEVC);
        let mut state = DecodeState::default();
        state.begin_batch(1);
        state.empty_key(&caps, false);
        state.note_decode_ok();
        assert_eq!(state.empty_keys, 0);
        for _ in 1..MAX_HW_DECODE_FAILS { state.empty_key(&caps, false); }
        state.begin_batch(2);
        assert_eq!(state.empty_keys, 0);
        for _ in 0..MAX_HW_DECODE_FAILS { state.empty_key(&caps, false); }
        assert!(state.prefer_software);
        assert_eq!(state.empty_keys, 0);
        for _ in 0..MAX_HW_DECODE_FAILS { state.empty_key(&caps, false); }
        assert_eq!(state.empty_keys, MAX_HW_DECODE_FAILS);
    }

    #[cfg(windows)]
    #[test]
    fn consecutive_hw_decode_errors_fall_back_to_software() {
        let mut st = DecodeState::default();
        let (caps, _rx) = watch::channel(CAN_HEVC);
        for _ in 0..(MAX_HW_DECODE_FAILS - 1) {
            assert!(!st.note_decode_err(&caps, false));
            assert!(!st.prefer_software);
        }
        // A successful frame resets the consecutive failure counter.
        st.note_decode_ok();
        assert_eq!(st.hw_decode_fails, 0);

        for _ in 0..(MAX_HW_DECODE_FAILS - 1) {
            assert!(!st.note_decode_err(&caps, false));
        }
        assert!(st.note_decode_err(&caps, false));
        assert!(st.prefer_software);
        // Already on software: subsequent errors do not re-trigger the transition.
        assert!(!st.note_decode_err(&caps, false));
    }
}
