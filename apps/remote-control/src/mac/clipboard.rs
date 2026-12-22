//! macOS: the clipboard, shared with the other side as on Windows: text,
//! images, and copied files (listed only; the other side fetches them when
//! it pastes). The other side's files go on the pasteboard as file URLs whose
//! data comes when asked for: when Finder pastes, AppKit asks (on the main
//! thread, which must run its run loop) and the files come over then, into a
//! temporary folder Finder copies from. `NSPasteboard` has no change
//! notification: its `changeCount` is polled every 250 ms.

#![allow(dead_code)]

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardItemDataProvider, NSPasteboardTypePNG, NSPasteboardTypeString,
    NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    clipfiles::{self, Entry, Source},
    log,
};

pub const MAX_TEXT: usize = 16 << 20;
pub const MAX_PIXELS: u64 = 40_000_000;
pub const MAX_TRANSFER: usize = 64 << 20;

pub const FORMAT_TEXT: u8 = 1;
pub const FORMAT_PNG: u8 = 2;
pub const FORMAT_FILES: u8 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// RGBA rows, top-down, straight alpha.
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
pub struct Remote {
    pub src: Arc<Source>,
    pub entries: Arc<Vec<Entry>>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Remote(copy {}, {})", self.src.seq, clipfiles::describe(&self.entries))
    }
}

impl PartialEq for Remote {
    fn eq(&self, o: &Remote) -> bool {
        Arc::ptr_eq(&self.src, &o.src)
    }
}

impl Eq for Remote {}

impl Hash for Remote {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.src.seq.hash(h);
        self.entries.hash(h);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    Text(String),
    Image(Image),
    Files(Vec<PathBuf>),
    Remote(Remote),
}

impl Content {
    pub fn describe(&self) -> String {
        match self {
            Content::Text(t) => format!("text ({} bytes)", t.len()),
            Content::Image(i) => format!("image {}x{}", i.width, i.height),
            Content::Files(p) => format!("{} copied files or folders", p.len()),
            Content::Remote(r) => clipfiles::describe(&r.entries),
        }
    }

    fn digest(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }

    pub fn encode(&self) -> Result<(u8, Vec<u8>)> {
        Ok(match self {
            Content::Text(t) => (FORMAT_TEXT, t.as_bytes().to_vec()),
            Content::Image(i) => (FORMAT_PNG, png_encode(i)?),
            Content::Files(_) | Content::Remote(_) => bail!("files are not sent as clipboard data"),
        })
    }

    pub fn decode(format: u8, data: &[u8]) -> Result<Content> {
        Ok(match format {
            FORMAT_TEXT => {
                if data.len() > MAX_TEXT {
                    bail!("text of {} bytes is too long", data.len());
                }
                Content::Text(String::from_utf8_lossy(data).into_owned())
            }
            FORMAT_PNG => Content::Image(png_decode(data)?),
            f => bail!("unknown clipboard format {f}"),
        })
    }
}

fn check_size(width: u64, height: u64) -> Result<()> {
    if width == 0 || height == 0 || width * height > MAX_PIXELS {
        bail!("image {width}x{height} is empty or larger than {MAX_PIXELS} pixels");
    }
    Ok(())
}

pub fn png_encode(img: &Image) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    enc.write_header()?.write_image_data(&img.rgba)?;
    Ok(out)
}

pub fn png_decode(data: &[u8]) -> Result<Image> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info()?;
    let info = reader.info();
    check_size(info.width as u64, info.height as u64)?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf)?;
    let (w, h) = (frame.width, frame.height);
    let rgba = match frame.color_type {
        png::ColorType::Rgba => buf[..frame.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..frame.buffer_size()].chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf[..frame.buffer_size()].chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => buf[..frame.buffer_size()].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => bail!("indexed png after normalization"),
    };
    Ok(Image { width: w, height: h, rgba })
}

/// What the pasteboard holds now: copied files first (Finder also puts their
/// names as text), then an image, then text.
fn read(pb: &NSPasteboard) -> Option<Content> {
    unsafe {
        if let Some(items) = pb.pasteboardItems() {
            let mut files = Vec::new();
            for item in items.iter() {
                if let Some(s) = item.stringForType(&NSString::from_str("public.file-url")) {
                    if let Some(url) = NSURL::URLWithString(&s)
                        && let Some(p) = url.path()
                    {
                        files.push(PathBuf::from(p.to_string()));
                    }
                }
            }
            if !files.is_empty() {
                return Some(Content::Files(files));
            }
        }
        for ty in [NSPasteboardTypePNG, NSPasteboardTypeTIFF] {
            if let Some(data) = pb.dataForType(ty) {
                if let Some(img) = image_from_data(&data, ty == NSPasteboardTypePNG) {
                    return Some(Content::Image(img));
                }
            }
        }
        if let Some(s) = pb.stringForType(NSPasteboardTypeString) {
            let t = s.to_string();
            if !t.is_empty() && t.len() <= MAX_TEXT {
                return Some(Content::Text(t));
            }
        }
    }
    None
}

/// A PNG (or TIFF, through AppKit's image rep) as RGBA.
fn image_from_data(data: &NSData, is_png: bool) -> Option<Image> {
    let bytes = data.to_vec();
    if is_png {
        return png_decode(&bytes).ok();
    }
    // TIFF: let AppKit turn it into PNG.
    unsafe {
        use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
        let rep = NSBitmapImageRep::imageRepWithData(data)?;
        let props = objc2_foundation::NSDictionary::new();
        let png = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)?;
        png_decode(&png.to_vec()).ok()
    }
}

pub(crate) fn get_text() -> Option<String> {
    unsafe {
        let items = NSPasteboard::generalPasteboard().pasteboardItems()?;
        items
            .iter()
            .find_map(|item| item.stringForType(NSPasteboardTypeString))
            .map(|text| text.to_string())
    }
}

pub(crate) fn set_text(text: String) -> Result<()> {
    let pb = NSPasteboard::generalPasteboard();
    write(&pb, &Content::Text(text))
}

fn write(pb: &NSPasteboard, c: &Content) -> Result<()> {
    unsafe {
        match c {
            Content::Text(t) => {
                pb.clearContents();
                if !pb.setString_forType(&NSString::from_str(t), NSPasteboardTypeString) {
                    bail!("NSPasteboard refused the text");
                }
            }
            Content::Image(i) => {
                let png = png_encode(i)?;
                pb.clearContents();
                let data = NSData::with_bytes(&png);
                if !pb.setData_forType(Some(&data), NSPasteboardTypePNG) {
                    bail!("NSPasteboard refused the image");
                }
            }
            Content::Files(paths) => {
                pb.clearContents();
                let urls: Vec<Retained<NSURL>> =
                    paths.iter().map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))).collect();
                let objs: Vec<Retained<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> =
                    urls.into_iter().map(ProtocolObject::from_retained).collect();
                let arr = NSArray::from_retained_slice(&objs);
                pb.writeObjects(&arr);
            }
            Content::Remote(r) => {
                let items = paste_items(r)?;
                pb.clearContents();
                let objs: Vec<Retained<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> =
                    items.into_iter().map(ProtocolObject::from_retained).collect();
                if !pb.writeObjects(&NSArray::from_retained_slice(&objs)) {
                    bail!("NSPasteboard refused the files");
                }
            }
        }
    }
    Ok(())
}

// ---- The other side's files, fetched when pasted

/// Where pasted files of the other side land before Finder copies them on
/// (one folder per copy; older ones go when a newer copy arrives).
fn paste_root() -> PathBuf {
    std::env::temp_dir().join("remote-control-paste")
}

/// A private type on each pasteboard item: which top-level entry it is.
const ENTRY_TYPE: &str = "com.rc.remote-control.entry";
const FILE_URL: &str = "public.file-url";

/// One copy of the other side's, as the pasteboard items' data provider.
struct PasteJob {
    src: Arc<Source>,
    entries: Arc<Vec<Entry>>,
    dir: PathBuf,
    /// Top-level entries already fetched (Finder may ask more than once).
    done: std::sync::Mutex<Vec<usize>>,
}

impl PasteJob {
    /// Fetches top-level entry `top` (a file, or a folder with all in it)
    /// into `dir`, and says where it is.
    fn fetch(&self, top: usize) -> Result<PathBuf> {
        let root = self.entries.get(top).context("no such entry")?;
        let path = self.dir.join(&root.rel);
        if self.done.lock().unwrap().contains(&top) {
            return Ok(path);
        }
        let t0 = std::time::Instant::now();
        let prefix = format!("{}/", root.rel);
        let mut bytes = 0u64;
        for (i, e) in self.entries.iter().enumerate() {
            if i != top && !e.rel.starts_with(&prefix) {
                continue;
            }
            let dest = self.dir.join(&e.rel);
            if e.dir {
                std::fs::create_dir_all(&dest)?;
            } else {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                clipfiles::fetch_file(&self.src, i as u32, e, &dest)?;
                bytes += e.size;
            }
        }
        self.done.lock().unwrap().push(top);
        log!("clipboard: pasted {} ({:.1} MB in {} ms)", root.rel, bytes as f64 / 1e6, t0.elapsed().as_millis());
        Ok(path)
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; the ivars are Rust's own.
    #[unsafe(super(NSObject))]
    #[name = "RcPasteProvider"]
    #[ivars = PasteJob]
    struct PasteProvider;

    unsafe impl NSObjectProtocol for PasteProvider {}

    unsafe impl NSPasteboardItemDataProvider for PasteProvider {
        /// Finder pastes: the file comes over now (AppKit asks on the main
        /// thread and waits for it).
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide(&self, _pb: Option<&NSPasteboard>, item: &NSPasteboardItem, ty: &NSString) {
            let top = item.stringForType(&NSString::from_str(ENTRY_TYPE)).and_then(|s| s.to_string().parse::<usize>().ok());
            let Some(top) = top else { return };
            match self.ivars().fetch(top) {
                Ok(path) => {
                    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                    if let Some(s) = url.absoluteString() {
                        item.setString_forType(&s, ty);
                    }
                }
                Err(e) => log!("clipboard: could not paste the other side's files: {e:#}"),
            }
        }
    }
);

impl PasteProvider {
    fn new(job: PasteJob) -> Retained<Self> {
        let this = Self::alloc().set_ivars(job);
        unsafe { msg_send![super(this), init] }
    }
}

/// The provider of the files on the pasteboard now (it holds the session's
/// connection: let go when the pasteboard gets something else).
struct Held(#[allow(dead_code)] Retained<PasteProvider>);
// SAFETY: only kept here and dropped; AppKit calls it on the main thread.
unsafe impl Send for Held {}
static HELD: std::sync::Mutex<Option<Held>> = std::sync::Mutex::new(None);

/// One pasteboard item per top-level file or folder of the other side's
/// copy, each a file URL that is fetched when pasted.
fn paste_items(r: &Remote) -> Result<Vec<Retained<NSPasteboardItem>>> {
    let root = paste_root();
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join(format!("{}-{}", std::process::id(), r.src.seq));
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let job = PasteJob { src: r.src.clone(), entries: r.entries.clone(), dir, done: std::sync::Mutex::new(Vec::new()) };
    let provider = PasteProvider::new(job);
    let types = NSArray::from_retained_slice(&[NSString::from_str(FILE_URL)]);
    let mut items = Vec::new();
    for (i, e) in r.entries.iter().enumerate() {
        if e.rel.contains('/') {
            continue;
        }
        let item = NSPasteboardItem::new();
        item.setString_forType(&NSString::from_str(&i.to_string()), &NSString::from_str(ENTRY_TYPE));
        if !item.setDataProvider_forTypes(ProtocolObject::from_ref(&*provider), &types) {
            bail!("NSPasteboardItem refused the data provider");
        }
        items.push(item);
    }
    *HELD.lock().unwrap() = Some(Held(provider));
    Ok(items)
}

/// The clipboard thread. Dropping it stops the thread.
pub struct Clipboard {
    set_tx: mpsc::Sender<Option<Content>>,
    thread: Option<JoinHandle<()>>,
}

impl Clipboard {
    /// Local changes arrive on `changed`.
    pub fn start(changed: UnboundedSender<Content>, _service: bool) -> Result<Clipboard> {
        let (set_tx, set_rx) = mpsc::channel::<Option<Content>>();
        let thread = std::thread::Builder::new().name("clipboard".into()).spawn(move || {
            let pb = NSPasteboard::generalPasteboard();
            let mut seen = pb.changeCount();
            // What both sides have now (sent or written): not sent again when
            // the pasteboard says so once more (our own write, or a clipboard
            // sharer such as a VM's or another remote tool putting it back).
            let mut synced: Option<u64> = None;
            loop {
                match set_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(Some(c)) => {
                        match write(&pb, &c) {
                            Ok(()) => {
                                synced = Some(c.digest());
                                log!("clipboard: set {}", c.describe());
                            }
                            Err(e) => log!("clipboard: {e:#}"),
                        }
                        seen = pb.changeCount();
                    }
                    Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                let now = pb.changeCount();
                if now != seen {
                    seen = now;
                    if let Some(c) = read(&pb) {
                        let digest = c.digest();
                        // Files are listed again on each copy: they may have changed.
                        if synced == Some(digest) && !matches!(c, Content::Files(_)) {
                            continue;
                        }
                        synced = Some(digest);
                        if changed.send(c).is_err() {
                            return;
                        }
                    }
                }
            }
        })?;
        Ok(Clipboard { set_tx, thread: Some(thread) })
    }

    /// Puts what the other side copied on the local clipboard.
    pub fn set(&self, c: Content) {
        let _ = self.set_tx.send(Some(c));
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = self.set_tx.send(None);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Copied files on the clipboard, one path per line (the `clip-files` command).
pub fn print_copied_files() -> Result<()> {
    let pb = NSPasteboard::generalPasteboard();
    if let Some(Content::Files(paths)) = read(&pb) {
        let out: String = paths.iter().map(|p| format!("{}\n", p.display())).collect();
        std::io::Write::write_all(&mut std::io::stdout(), out.as_bytes())?;
    }
    Ok(())
}

/// Copies an RGBA image to the clipboard (the lobby's QR code "copy").
pub fn copy_image<W>(_window: W, img: &Image) -> Result<()> {
    let pb = NSPasteboard::generalPasteboard();
    write(&pb, &Content::Image(img.clone()))
}
