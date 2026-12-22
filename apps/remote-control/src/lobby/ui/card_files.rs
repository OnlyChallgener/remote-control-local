use std::path::PathBuf;

use anyhow::Result;
#[cfg(not(windows))]
use anyhow::ensure;
use egui::Ui;
use crate::{
    files::api::{TransferSnapshot, TransferState},
    i18n::{is_en, tr},
};

pub(super) struct TextSendModal {
    pub(super) id: iroh::EndpointId,
    pub(super) name: String,
    pub(super) body: String,
    pub(super) offline: bool,
    pub(super) focus: bool,
}

impl TextSendModal {
    pub(super) fn new(id: iroh::EndpointId, name: String, online: bool) -> Self {
        Self { id, name, body: String::new(), offline: !online, focus: true }
    }

    pub(super) fn error(&self) -> Option<&'static str> {
        use rc_proto::files::{MAX_TEXT, validate_text};
        if self.body.is_empty() || validate_text(&self.body).is_ok() {
            None
        } else if self.body.len() > MAX_TEXT {
            Some(tr("文字不能超过 64 KiB", "Text exceeds 64 KiB"))
        } else {
            Some(tr("文字含空字符", "Text contains NUL"))
        }
    }
}

// egui keeps undo data by widget id, even after the draft String is dropped.
pub(super) fn clear_text_input(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(egui::Id::new("text_send_input")));
}

fn text_link(text: &str) -> Option<reqwest::Url> {
    let (scheme, rest) = text.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || rest.starts_with('/') || text.contains(['\\', '<', '>', '"'])
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = reqwest::Url::parse(text).ok()?;
    (url.has_host() && url.username().is_empty() && url.password().is_none()).then_some(url)
}

pub(super) fn text_card(ctx: &egui::Context, pending: &mut Option<(String, String)>) {
    let Some((from, text)) = pending.as_ref() else { return };
    let mut close = false;
    egui::Area::new(egui::Id::new("received_text"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(14).show(ui, |ui| {
                ui.set_width(312.0f32.min(ctx.content_rect().width() - 60.0));
                let title = if is_en() { format!("Text from {from}") } else { format!("{from} 发来文字") };
                ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
                let mut job = egui::text::LayoutJob::simple(
                    text.chars().take(512).collect(), egui::FontId::proportional(14.0),
                    ui.visuals().text_color(), ui.available_width(),
                );
                job.wrap.max_rows = 3;
                job.wrap.break_anywhere = true;
                ui.add(egui::Label::new(ui.painter().layout_job(job)).selectable(false));
                ui.horizontal(|ui| {
                    close = ui.button(tr("关闭", "Dismiss")).clicked();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("复制", "Copy")).clicked() {
                            ctx.copy_text(text.clone());
                            close = true;
                        }
                        if let Some(url) = text_link(text)
                            && ui.button(tr("打开链接", "Open link")).clicked()
                        {
                            ctx.open_url(egui::OpenUrl::new_tab(url.as_str()));
                            close = true;
                        }
                    });
                });
            });
        });
    if close {
        *pending = None;
        ctx.request_repaint();
    }
}

/// The send row cannot depend on a Segoe icon font on macOS or Linux.
#[cfg(not(windows))]
pub(super) fn send_icon(p: &egui::Painter, center: egui::Pos2, index: usize, color: egui::Color32) {
    let pt = |x: f32, y: f32| center + egui::vec2(x, y);
    let pen = egui::Stroke::new(1.5, color);
    match index {
        0 => {
            p.add(egui::Shape::closed_line(vec![pt(-6., -8.), pt(2., -8.), pt(6., -4.), pt(6., 8.), pt(-6., 8.)], pen));
            p.line_segment([pt(-3., 2.), pt(3., 2.)], pen);
        }
        1 => {
            p.add(egui::Shape::closed_line(vec![
                pt(-8., -6.), pt(-2., -6.), pt(0., -4.), pt(8., -4.), pt(8., 6.), pt(-8., 6.),
            ], pen));
        }
        _ => {
            for y in [-5., 0., 5.] {
                p.line_segment([pt(-7., y), pt(if y > 0. { 2. } else { 7. }, y)], pen);
            }
        }
    }
}

pub(super) fn folder_message() -> &'static str {
    tr("仅在线电脑支持发送文件夹", "Folders can only be sent to online computers")
}

pub(super) fn drop_error(sources: &[PathBuf], online: bool, phone: bool, own: bool) -> Option<&'static str> {
    if (phone || !online) && sources.iter().any(|p| p.is_dir()) {
        Some(folder_message())
    } else if !online && !own {
        Some(tr("仅我的设备支持离线待取", "Offline delivery is only available for My Devices"))
    } else {
        None
    }
}

pub(super) fn badge(jobs: &[TransferSnapshot], own: bool) -> Option<String> {
    #[cfg(windows)]
    {
        let count = jobs.iter().filter(|j| matches!(j.state, TransferState::Running | TransferState::Interrupted | TransferState::Queued)).count();
        // A narrow device badge cannot show several independent jobs. Use the
        // item count; the full-width transfer bar displays aggregate bytes and speed.
        if count > 1 { return Some(format!("{} ×{count}", tr("传输任务", "Transfers"))); }
        if jobs.iter().any(|j| matches!(j.state, TransferState::Running) && j.bytes_total > 0 && j.bytes_done >= j.bytes_total) {
            return Some(tr("等待对方确认", "Awaiting confirmation").to_owned());
        }
    }
    let active = jobs.iter().filter_map(|job| {
        let (priority, label) = match job.state {
            TransferState::Running => (0, tr("正在发送", "Sending")),
            TransferState::Interrupted => (1, tr("文件传输重连中…", "Reconnecting file transfer…")),
            TransferState::Queued => (2, tr("等待接收", "Waiting for acceptance")),
            _ => return None,
        };
        Some((priority, label, job))
    }).min_by_key(|(priority, _, _)| *priority);
    if let Some((_, label, job)) = active {
        if !matches!(job.state, TransferState::Queued) && job.bytes_total > 0 {
            return Some(format!("{label} {:.0}%", job.bytes_done as f64 * 100.0 / job.bytes_total as f64));
        }
        return Some(label.to_owned());
    }
    let n = jobs.iter().filter(|j| own && matches!(j.state, TransferState::Pending)).count();
    (n > 0).then(|| if is_en() { format!("{n} pending · Keep this PC online") } else { format!("待取 {n} 项（需本机在线）") })
}

pub(super) fn cancel_menu(button: &egui::Response, jobs: &[TransferSnapshot], own: bool) -> Option<u128> {
    let mut cancel = None;
    egui::Popup::menu(button).show(|ui| {
        ui.set_width(260.0);
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            for job in jobs.iter().filter(|j| match j.state {
                TransferState::Queued | TransferState::Running | TransferState::Interrupted => true,
                TransferState::Pending => own,
                _ => false,
            }) {
                ui.push_id(job.id, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(tr("取消", "Cancel")).clicked() {
                            cancel = Some(job.id);
                            ui.close();
                        }
                        ui.add(egui::Label::new(job.label.as_str()).truncate());
                    });
                });
            }
        });
    });
    cancel
}

pub(crate) fn take_drop(ui: &Ui, rect: egui::Rect) -> Vec<PathBuf> {
    if ui.input(|i| i.raw.dropped_files.is_empty()) {
        return Vec::new();
    }
    // OLE may deliver paths without a CursorMoved event. Never use the previously hovered device.
    #[cfg(windows)]
    let pos = {
        let mut p = windows::Win32::Foundation::POINT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) }.is_err() {
            return Vec::new();
        }
        ui.input(|i| i.viewport().inner_rect)
            .map(|r| egui::pos2(p.x as f32, p.y as f32) / ui.ctx().pixels_per_point() - r.min.to_vec2())
    };
    #[cfg(not(windows))]
    let pos = ui.ctx().pointer_latest_pos();
    if !pos.is_some_and(|p| rect.intersect(ui.clip_rect()).contains(p) && ui.ctx().layer_id_at(p) == Some(ui.layer_id())) {
        return Vec::new();
    }
    ui.ctx().input_mut(|i| std::mem::take(&mut i.raw.dropped_files)).into_iter().filter_map(|f| f.path).collect()
}

pub(super) type PickResult = std::sync::mpsc::Receiver<Result<Vec<PathBuf>>>;
#[cfg(win_mac_desktop)]
pub(super) type SavePickResult = std::sync::mpsc::Receiver<Result<Option<PathBuf>>>;

pub(super) fn start_picker(ui: &Ui, folder: bool) -> PickResult {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ui.ctx().clone();
    #[cfg(windows)]
    let owner = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }.0 as isize;
    std::thread::spawn(move || {
        #[cfg(windows)]
        let result = pick(folder, owner);
        #[cfg(not(windows))]
        let result = pick(folder);
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    rx
}

/// Shows a native Save dialog and writes `content` atomically on the worker thread so the UI never blocks.
#[cfg(win_mac_desktop)]
pub(super) fn start_save_text(ui: &Ui, default_name: &str, content: String) -> SavePickResult {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ui.ctx().clone();
    let default_name = default_name.to_owned();
    #[cfg(windows)]
    let owner = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }.0 as isize;
    std::thread::spawn(move || {
        #[cfg(windows)]
        let picked = pick_save(&default_name, owner);
        #[cfg(target_os = "macos")]
        let picked = pick_save(&default_name);
        let result = picked.and_then(|opt| match opt {
            Some(path) => crate::store::write_atomic(&path, content.as_bytes()).map(|()| Some(path)),
            None => Ok(None),
        });
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    rx
}

#[cfg(windows)]
fn pick(folder: bool, owner: isize) -> Result<Vec<PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::{
            Shell::{FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH},
        },
    };

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> Result<_> {
            let picker: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let flags = if folder { FOS_PICKFOLDERS } else { FOS_ALLOWMULTISELECT };
            picker.SetOptions(picker.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | flags)?;
            if let Err(e) = picker.Show((owner != 0).then_some(HWND(owner as *mut _))) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(Vec::new());
                }
                return Err(e.into());
            }
            let items = picker.GetResults()?;
            let mut paths = Vec::new();
            for i in 0..items.GetCount()? {
                let p = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                paths.push(PathBuf::from(OsString::from_wide(p.as_wide())));
                CoTaskMemFree(Some(p.0.cast()));
            }
            Ok(paths)
        })();
        CoUninitialize();
        result
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn pick(folder: bool) -> Result<Vec<PathBuf>> {
    let script = r#"
        function run(args) {
            const app = Application.currentApplication();
            app.includeStandardAdditions = true;
            try {
                const files = args[0] === 'folder' ? [app.chooseFolder()] : app.chooseFile({multipleSelectionsAllowed: true});
                return JSON.stringify(files.map(f => f.toString()));
            } catch(e) { if (e.errorNumber === -128) return "[]"; throw e; }
        }
    "#;
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script, if folder { "folder" } else { "files" }]).output()?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[cfg(target_os = "linux")]
pub(crate) fn pick(folder: bool) -> Result<Vec<PathBuf>> {
    let mut picker = std::process::Command::new("zenity");
    picker.arg("--file-selection");
    if folder {
        picker.arg("--directory");
    } else {
        // A file name can contain newlines but not a slash.
        picker.args(["--multiple", "--separator=//"]);
    }
    let output = picker.output()?;
    if output.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = std::str::from_utf8(&output.stdout)?;
    let paths = text.strip_suffix('\n').unwrap_or(text);
    Ok(paths.split("//").filter(|s| !s.is_empty()).map(PathBuf::from).collect())
}

#[cfg(windows)]
fn pick_save(default_name: &str, owner: isize) -> Result<Option<PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        core::{HSTRING, w},
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT,
                FileSaveDialog, IFileSaveDialog, SIGDN_FILESYSPATH,
            },
        },
    };

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> Result<_> {
            let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            dlg.SetOptions(dlg.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_OVERWRITEPROMPT)?;
            let filters = [
                COMDLG_FILTERSPEC { pszName: w!("Markdown (*.md)"), pszSpec: w!("*.md") },
                COMDLG_FILTERSPEC { pszName: w!("All files (*.*)"), pszSpec: w!("*.*") },
            ];
            let _ = dlg.SetFileTypes(&filters);
            let _ = dlg.SetDefaultExtension(w!("md"));
            dlg.SetFileName(&HSTRING::from(default_name))?;
            if let Err(e) = dlg.Show((owner != 0).then_some(HWND(owner as *mut _))) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(e.into());
            }
            let p = dlg.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(OsString::from_wide(p.as_wide()));
            CoTaskMemFree(Some(p.0.cast()));
            Ok(Some(path))
        })();
        CoUninitialize();
        result
    }
}

#[cfg(target_os = "macos")]
fn pick_save(default_name: &str) -> Result<Option<PathBuf>> {
    let script = r#"
        function run(args) {
            const app = Application.currentApplication();
            app.includeStandardAdditions = true;
            try {
                return JSON.stringify(app.chooseFileName({defaultName: args[0]}).toString());
            } catch(e) { if (e.errorNumber === -128) return "null"; throw e; }
        }
    "#;
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script, default_name]).output()?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_link_requires_a_single_http_url() {
        for link in ["https://example.org/a:1?q=中文#top", "HTTP://[::1]:8080/"] {
            assert!(text_link(link).is_some(), "{link}");
        }
        for text in [
            "https://", "https:///foo", "https://a:65536", "see https://example.org",
            "https://a\n", "https://a https://b", "https://a\tb", "https://a\\b",
            "https://good.example@evil.example", "file:///C:/a", "javascript:alert(1)",
        ] {
            assert!(text_link(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn folder_drop_requires_an_online_computer_even_for_my_devices() {
        let mixed = [PathBuf::from("Cargo.toml"), PathBuf::from(".")];
        for (online, phone, own) in [(true, true, true), (false, false, true), (false, false, false)] {
            assert_eq!(drop_error(&mixed, online, phone, own), Some(folder_message()));
        }
        assert_eq!(drop_error(&mixed, true, false, false), None);
        assert_eq!(drop_error(&mixed[..1], false, true, true), None);
        assert!(drop_error(&mixed[..1], false, false, false).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn file_transfer_badge_never_selects_a_stalled_job_or_calls_unconfirmed_done() {
        let mut jobs = [
            TransferSnapshot { id: 1, label: "stalled".into(), bytes_done: 0, bytes_total: 10, state: TransferState::Running },
            TransferSnapshot { id: 2, label: "flowing".into(), bytes_done: 8, bytes_total: 10, state: TransferState::Running },
        ];
        let summary = Some(format!("{} ×2", tr("传输任务", "Transfers")));
        assert_eq!(badge(&jobs, true), summary);
        jobs.swap(0, 1);
        assert_eq!(badge(&jobs, true), summary);
        jobs[0].bytes_done = 10;
        assert_eq!(badge(&jobs[..1], true).as_deref(), Some(tr("等待对方确认", "Awaiting confirmation")));
    }

    #[test]
    fn interrupted_file_badge_shows_progress_before_offline_pending() {
        let jobs = [
            TransferSnapshot { id: 1, label: "pending".into(), bytes_done: 0, bytes_total: 2, state: TransferState::Pending },
            TransferSnapshot { id: 2, label: "interrupted".into(), bytes_done: 1, bytes_total: 2, state: TransferState::Interrupted },
        ];
        assert_eq!(
            badge(&jobs, true),
            Some(format!("{} 50%", tr("文件传输重连中…", "Reconnecting file transfer…"))),
        );
        assert!(badge(&jobs[..1], false).is_none());
    }
}
