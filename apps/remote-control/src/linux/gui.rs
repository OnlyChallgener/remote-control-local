//! Linux desktop windows. Only the event-loop thread owns winit and the GPU.
//! The surface lifecycle follows the existing macOS egui-wgpu lobby host.
use crate::codec::Picture;
use anyhow::{Context, Result, anyhow, ensure};
use egui::{ViewportId, epaint};
use egui_wgpu::wgpu;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{DeviceEvent, DeviceId, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

#[derive(Clone, Copy, Debug)]
pub enum Wake {
    Repaint,
    RepaintAt(Instant),
    Deadline(Instant),
    Show,
    Quit,
}

pub trait App {
    fn ui(&mut self, ui: &mut egui::Ui, window: &Window);
    fn event(&mut self, _window: &Window, _event: &WindowEvent) -> bool {
        false
    }
    fn motion(&mut self, _delta: (f64, f64)) {}
    fn picture(&mut self) -> Option<Picture> {
        None
    }
    fn viewport(&self) -> Option<egui::Rect> {
        None
    }
    fn finished(&self) -> bool {
        false
    }
    fn poll(&mut self, _window: &Window) {}
}

pub fn run(
    title: String,
    size: [f64; 2],
    build: impl FnOnce(EventLoopProxy<Wake>) -> Result<Box<dyn App>>,
) -> Result<()> {
    let event_loop = EventLoop::<Wake>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let app = build(proxy.clone())?;
    let mut shell = Shell {
        app,
        title,
        size,
        host: None,
        proxy,
        error: None,
        next: None,
        deadline: None,
    };
    event_loop.run_app(&mut shell)?;
    shell.error.map_or(Ok(()), Err)
}

struct Shell {
    app: Box<dyn App>,
    title: String,
    size: [f64; 2],
    host: Option<Host>,
    proxy: EventLoopProxy<Wake>,
    error: Option<anyhow::Error>,
    next: Option<Instant>,
    deadline: Option<Instant>,
}
struct Host {
    window: Arc<Window>,
    ctx: egui::Context,
    state: egui_winit::State,
    gpu: Gpu,
}

const CJK_FONTS: &[&str] = &[
    "/usr/share/fonts/opentype/source-han-sans/SourceHanSansCN-Regular.otf",
    "/usr/share/fonts/opentype/adobe/SourceHanSansCN-Regular.otf",
    "/usr/share/fonts/adobe-source-han-sans-cn/SourceHanSansCN-Regular.otf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    "/usr/share/fonts/wqy-microhei/wqy-microhei.ttc",
    "/usr/share/fonts/wqy-zenhei/wqy-zenhei.ttc",
    "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    "/usr/share/fonts/truetype/droid/DroidSansFallback.ttf",
];

fn is_sfnt_font(data: &[u8]) -> bool {
    matches!(data.get(..4), Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"ttcf"))
        && data.len() >= 12
}

fn fc_match_face(output: &[u8]) -> Option<(PathBuf, u32)> {
    let (file, index) = std::str::from_utf8(output)
        .ok()?
        .trim_end_matches(['\r', '\n'])
        .split_once('\t')?;
    let path = PathBuf::from(file);
    path.is_absolute().then_some((path, index.parse().ok()?))
}

fn run_fc_match() -> Option<(PathBuf, u32)> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new("fc-match")
        // Bare "zh" can match a Latin font or the Japanese face of Noto CJK.
        .args(["-f", "%{file}\t%{index}", ":lang=zh-cn"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if !status.success() {
        return None;
    }
    let mut out = Vec::new();
    child.stdout.take()?.read_to_end(&mut out).ok()?;
    fc_match_face(&out)
}

fn font_face(data: Vec<u8>, index: u32) -> Option<egui::FontData> {
    if !is_sfnt_font(&data) {
        return None;
    }
    // egui panics on an out-of-range face, e.g. after a font cache goes stale.
    let faces = if data.starts_with(b"ttcf") {
        u32::from_be_bytes(data[8..12].try_into().unwrap())
    } else {
        1
    };
    if index >= faces {
        return None;
    }
    let mut font_data = egui::FontData::from_owned(data);
    font_data.index = index;
    Some(font_data)
}

fn cjk_font() -> Option<egui::FontData> {
    // A fixed path alone cannot select a locale-specific face in a collection.
    run_fc_match()
        .into_iter()
        .chain(CJK_FONTS.iter().map(|file| (PathBuf::from(file), 0)))
        .find_map(|(file, index)| font_face(std::fs::read(file).ok()?, index))
}

impl Shell {
    fn init(&self, el: &ActiveEventLoop) -> Result<Host> {
        let window = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title(self.title.clone())
                    .with_inner_size(LogicalSize::new(self.size[0], self.size[1]))
                    .with_min_inner_size(LogicalSize::new(480., 320.)),
            )?,
        );
        let gpu = Gpu::new(el.owned_display_handle(), window.clone())?;
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        let proxy = self.proxy.clone();
        ctx.set_request_repaint_callback(move |r| {
            if r.delay.is_zero() {
                let _ = proxy.send_event(Wake::Repaint);
            } else if let Some(at) = Instant::now().checked_add(r.delay) {
                let _ = proxy.send_event(Wake::RepaintAt(at));
            }
        });
        let font_ctx = ctx.clone();
        let repaint = self.proxy.clone();
        std::thread::spawn(move || {
            if let Some(font) = cjk_font() {
                let mut fonts = egui::FontDefinitions::default();
                fonts.font_data.insert("CJK".into(), Arc::new(font));
                for names in fonts.families.values_mut() {
                    names.push("CJK".into());
                }
                font_ctx.set_fonts(fonts);
                let _ = repaint.send_event(Wake::Repaint);
            }
        });
        let state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            el,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        Ok(Host {
            window,
            ctx,
            state,
            gpu,
        })
    }
    fn draw(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let Some(h) = self.host.as_mut() else {
            return Ok(());
        };
        let size = h.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        h.gpu.resize(size.width, size.height);
        if let Some(pic) = self.app.picture() {
            h.gpu.upload(&pic)?;
        }
        let mut raw = h.state.take_egui_input(&h.window);
        let mut info = egui::ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &h.ctx, &h.window, false);
        raw.viewports.insert(ViewportId::ROOT, info);
        let out = h.ctx.run_ui(raw, |ui| self.app.ui(ui, &h.window));
        h.state
            .handle_platform_output_with_event_loop(&h.window, el, out.platform_output);
        let prims = h.ctx.tessellate(out.shapes, out.pixels_per_point);
        h.gpu.paint(
            self.app.viewport(),
            [0.027, 0.034, 0.045, 1.0],
            out.pixels_per_point,
            &out.textures_delta,
            &prims,
        );
        if self.app.finished() {
            el.exit();
        }
        Ok(())
    }
}
impl ApplicationHandler<Wake> for Shell {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.host.is_none() {
            match self.init(el) {
                Ok(h) => {
                    h.window.request_redraw();
                    self.host = Some(h)
                }
                Err(e) => {
                    self.error = Some(e);
                    el.exit();
                }
            }
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::RepaintAt(at) => { self.next = Some(self.next.map_or(at, |old| old.min(at))); return; }
            Wake::Deadline(at) => { self.deadline = Some(at); return; }
            _ => {}
        }
        if let Some(h) = &self.host {
            match event {
                Wake::Deadline(_) | Wake::RepaintAt(_) => unreachable!(),
                Wake::Repaint => h.window.request_redraw(),
                Wake::Show => {
                    h.window.set_visible(true);
                    h.window.set_minimized(false);
                    h.window.focus_window();
                    h.window.request_redraw();
                }
                Wake::Quit => el.exit(),
            }
        }
    }
    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event {
            self.app.motion(delta);
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(h) = &mut self.host else { return };
        if self.app.event(&h.window, &event) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.draw(el) {
                    self.error = Some(e);
                    el.exit();
                }
            }
            other => {
                if h.state.on_window_event(&h.window, &other).repaint
                    || matches!(
                        other,
                        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }
                    )
                {
                    h.window.request_redraw();
                }
            }
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(h) = &self.host {
            self.app.poll(&h.window);
            if self.next.is_some_and(|at| Instant::now() >= at) {
                self.next = None;
                h.window.request_redraw();
            }
        }
        if self.app.finished() {
            el.exit();
            return;
        }
        let next = self.next.into_iter().chain(self.deadline).min();
        el.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    renderer: egui_wgpu::Renderer,
    planes: Option<Planes>,
}

fn gpu_candidates(requested: Option<wgpu::Backends>) -> Vec<(wgpu::Backends, bool)> {
    use wgpu::Backends as B;
    match requested.filter(|b| !b.is_empty()) {
        Some(backends) => vec![(backends, false)],
        None => vec![(B::VULKAN, false), (B::GL, false), (B::VULKAN | B::GL, true)],
    }
}

fn surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    // Prefer gamma-space blending for egui, but accept sRGB-only GLES surfaces.
    formats.iter().copied().find(|f| !f.is_srgb()).or_else(|| formats.first().copied())
}

impl Gpu {
    fn new(display: winit::event_loop::OwnedDisplayHandle, window: Arc<Window>) -> Result<Gpu> {
        let mut failures = Vec::new();
        for (backends, fallback) in gpu_candidates(wgpu::Backends::from_env()) {
            match Self::try_new(display.clone(), &window, backends, fallback) {
                Ok(gpu) => return Ok(gpu),
                Err(e) => failures.push(format!("{backends:?} fallback={fallback}: {e:#}")),
            }
        }
        Err(anyhow!("GPU initialization failed: {}", failures.join("; ")))
    }

    fn try_new(
        display: winit::event_loop::OwnedDisplayHandle,
        window: &Arc<Window>,
        backends: wgpu::Backends,
        fallback: bool,
    ) -> Result<Gpu> {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display));
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);
        let surface = instance
            .create_surface(window.clone())
            .context("create_surface")?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: fallback,
            compatible_surface: Some(&surface),
        }))
        .context("request_adapter")?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .context("request_device")?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| anyhow!("the window's surface is not supported"))?;
        config.format = surface_format(&surface.get_capabilities(&adapter).formats)
            .context("surface has no supported formats")?;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        config.desired_maximum_frame_latency = 1;
        // configure returns (), reporting failures through the device error scopes.
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        surface.configure(&device, &config);
        for scope in [validation, internal, oom] {
            if let Some(error) = pollster::block_on(scope.pop()) {
                return Err(anyhow!("surface configuration failed: {error}"));
            }
        }
        let renderer = egui_wgpu::Renderer::new(
            &device,
            config.format,
            egui_wgpu::RendererOptions::default(),
        );
        let info = adapter.get_info();
        crate::log!("Linux GPU: {} ({:?}, fallback={fallback})", info.name, info.backend);
        Ok(Gpu {
            surface,
            device,
            queue,
            config,
            renderer,
            planes: None,
        })
    }

    fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w == self.config.width && h == self.config.height) {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.device, &self.config);
    }

    fn paint(
        &mut self,
        video: Option<egui::Rect>,
        clear: [f32; 4],
        ppp: f32,
        textures: &egui::TexturesDelta,
        prims: &[epaint::ClippedPrimitive],
    ) {
        // Textures first, also when no frame can be drawn now (hidden,
        // occluded): egui sends each full upload only once.
        for (id, delta) in &textures.set {
            self.renderer
                .update_texture(&self.device, &self.queue, *id, delta);
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Some(t),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                None
            }
            _ => None,
        };
        let Some(frame) = frame else {
            for id in &textures.free {
                self.renderer.free_texture(id);
            }
            // The next frame draws everything again.
            return;
        };
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.config.width, self.config.height],
            pixels_per_point: ppp,
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lobby"),
            });
        let extra =
            self.renderer
                .update_buffers(&self.device, &self.queue, &mut enc, prims, &screen);
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lobby"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] as f64,
                            g: clear[1] as f64,
                            b: clear[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            if let (Some(p), Some(rect)) = (&self.planes, video) {
                let rect = rect.intersect(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(
                        self.config.width as f32 / ppp,
                        self.config.height as f32 / ppp,
                    ),
                ));
                if rect.is_positive() {
                    pass.set_viewport(
                        rect.left() * ppp,
                        rect.top() * ppp,
                        rect.width() * ppp,
                        rect.height() * ppp,
                        0.0,
                        1.0,
                    );
                    pass.set_pipeline(&p.pipeline);
                    pass.set_bind_group(0, &p.group, &[]);
                    pass.draw(0..3, 0..1);
                    pass.set_viewport(
                        0.,
                        0.,
                        self.config.width as f32,
                        self.config.height as f32,
                        0.,
                        1.,
                    );
                }
            }
            self.renderer.render(&mut pass, prims, &screen);
        }
        self.queue.submit(extra.into_iter().chain([enc.finish()]));
        frame.present();
        for id in &textures.free {
            self.renderer.free_texture(id);
        }
    }
}

struct Planes {
    textures: [wgpu::Texture; 3],
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
    full: bool,
}

fn plane_sizes(w: u32, h: u32) -> [(u32, u32); 3] {
    let half = (w.div_ceil(2), h.div_ceil(2));
    [(w, h), half, half]
}

impl Gpu {
    fn upload(&mut self, p: &Picture) -> Result<()> {
        let limit = self.device.limits().max_texture_dimension_2d;
        ensure!(
            p.width > 0 && p.height > 0 && p.width <= limit && p.height <= limit,
            "unsupported video dimensions"
        );
        let sizes = plane_sizes(p.width, p.height);
        let planes_data = p.planes();
        for ((w, h), (data, stride)) in sizes.into_iter().zip(planes_data) {
            let min_len = (stride as usize)
                .checked_mul(h as usize - 1)
                .and_then(|v| v.checked_add(w as usize));
            ensure!(
                stride >= w && min_len.is_some_and(|n| data.len() >= n),
                "invalid I420 plane size"
            );
        }
        if self.planes.as_ref().is_none_or(|s| {
            s.textures[0].width() != p.width
                || s.textures[0].height() != p.height
                || s.full != p.full_range
        }) {
            self.planes = Some(Planes::new(
                &self.device,
                self.config.format,
                sizes,
                p.full_range,
            ));
        }
        let planes = self.planes.as_ref().unwrap();
        for (tex, (data, stride)) in planes.textures.iter().zip(planes_data) {
            self.queue.write_texture(
                tex.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
                tex.size(),
            );
        }
        Ok(())
    }
}

impl Planes {
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        sizes: [(u32, u32); 3],
        full: bool,
    ) -> Self {
        let textures = sizes.map(|(width, height)| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("I420 plane"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("I420 BT.709"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("i420.wgsl")
                    .replace("FULL_RANGE", if full { "true" } else { "false" })
                    .replace(
                        "SRGB_TARGET",
                        if format.is_srgb() { "true" } else { "false" },
                    )
                    .into(),
            ),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("I420"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let views = textures
            .each_ref()
            .map(|t| t.create_view(&Default::default()));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("I420"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&views[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&views[2]),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            textures,
            pipeline,
            group,
            full,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backend_order_respects_explicit_override() {
        use super::{gpu_candidates, wgpu::Backends as B};
        let fallback = [(B::VULKAN, false), (B::GL, false), (B::VULKAN | B::GL, true)];
        assert_eq!(gpu_candidates(None), fallback);
        assert_eq!(gpu_candidates(Some(B::empty())), fallback);
        for backends in [B::GL, B::VULKAN, B::VULKAN | B::GL] {
            assert_eq!(gpu_candidates(Some(backends)), [(backends, false)]);
        }
    }

    #[test]
    fn prefer_plain_surface_but_accept_srgb_only() {
        use super::{surface_format, wgpu::TextureFormat::*};
        assert_eq!(surface_format(&[]), None);
        assert_eq!(surface_format(&[Bgra8UnormSrgb, Rgba8UnormSrgb]), Some(Bgra8UnormSrgb));
        assert_eq!(surface_format(&[Bgra8UnormSrgb, Rgba8Unorm, Bgra8Unorm]), Some(Rgba8Unorm));
    }

    #[test]
    fn cjk_font_paths_and_fc_match_output() {
        use super::{CJK_FONTS, fc_match_face, is_sfnt_font};
        use std::path::Path;
        for family in ["NotoSansCJK", "SourceHanSansCN", "wqy-microhei", "wqy-zenhei", "DroidSansFallback"] {
            assert!(CJK_FONTS.iter().any(|p| Path::new(p).is_absolute() && p.contains(family)));
        }
        assert_eq!(
            fc_match_face(b"/usr/share/fonts/a b.ttc\t2\n"),
            Some(("/usr/share/fonts/a b.ttc".into(), 2))
        );
        assert_eq!(fc_match_face(b"/a.otf\t0"), Some(("/a.otf".into(), 0)));
        assert_eq!(fc_match_face(b" \n"), None);
        assert_eq!(fc_match_face(b""), None);
        assert_eq!(fc_match_face(b"relative.otf"), None);
        assert_eq!(fc_match_face(b"relative.otf\t0"), None);
        assert_eq!(fc_match_face(b"\xff"), None);
        assert_eq!(fc_match_face(b"/\xff\t2"), None);
        assert_eq!(fc_match_face(b"/a.ttc"), None);
        assert_eq!(fc_match_face(b"/a.ttc\t"), None);
        assert_eq!(fc_match_face(b"/a.ttc\t-1"), None);
        assert_eq!(fc_match_face(b"/a.ttc\t4294967296"), None);
        for magic in [b"\x00\x01\x00\x00", b"OTTO", b"true", b"ttcf"] {
            let mut buf = magic.to_vec();
            buf.resize(12, 0);
            assert!(is_sfnt_font(&buf));
        }
        assert!(!is_sfnt_font(b"OTTO"));
        assert!(!is_sfnt_font(b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00"));
        assert!(!is_sfnt_font(b"STARTFONT 2.1\n"));
    }

    #[test]
    fn font_data_uses_the_selected_collection_face() {
        use super::font_face;
        let ttc = b"ttcf\0\x01\0\0\0\0\0\x03";
        assert_eq!(font_face(ttc.to_vec(), 2).unwrap().index, 2);
        assert!(font_face(ttc.to_vec(), 3).is_none());
        assert!(font_face(b"OTTO\0\0\0\0\0\0\0\0".to_vec(), 1).is_none());
    }

    #[test]
    #[ignore = "requires a Vulkan or OpenGL adapter (software Vulkan is sufficient)"]
    fn i420_pipeline_accepts_both_ranges() {
        use super::*;
        let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
        options.backends = wgpu::Backends::VULKAN | wgpu::Backends::GL;
        let instance = wgpu::Instance::new(options);
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, _) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        for full in [true, false] {
            let _ = Planes::new(
                &device,
                wgpu::TextureFormat::Rgba8Unorm,
                plane_sizes(641, 479),
                full,
            );
        }
    }

    #[test]
    fn chroma_rounds_up() {
        assert_eq!(
            super::plane_sizes(641, 479),
            [(641, 479), (321, 240), (321, 240)]
        );
    }
}
