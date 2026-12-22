//! The management screen: `rc-relay` with no command, in the container's
//! console. Left, the relay's codes; right, the members and their guests for
//! the selected code; below, the selected code summary (press c to copy or
//! show as one unwrapped line).
//! Keys: ↑↓ select, Tab / ←→ switch lists, n new code, c copy, r rename,
//! d delete/kick, u undo, q quit. Changes go straight into the state files,
//! which the running relay picks up within 2 s; who is online comes from its
//! `status.txt`.

use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use iroh_base::{EndpointId, RelayUrl};
use ratatui::{
    Frame,
    crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    layout::{Constraint, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use rc_ident::{proof::unix_now, relay_code::RelayCode};

use crate::{
    api::{Guest, Kind},
    config::Config,
    state::{Code, Kicked, Owner, Status, Store},
};

const ACCENT: Color = Color::Rgb(91, 140, 255);
const CYAN: Color = Color::Rgb(95, 215, 215);
const GREEN: Color = Color::Rgb(74, 222, 128);
const RED: Color = Color::Rgb(248, 113, 113);
const FG: Color = Color::Rgb(215, 218, 224);
const GUEST_FG: Color = Color::Rgb(180, 188, 204);
const DIM: Color = Color::Rgb(107, 114, 128);
const LINE: Color = Color::Rgb(52, 58, 74);
const SEL: Color = Color::Rgb(30, 42, 74);
const SEL_IDLE: Color = Color::Rgb(26, 31, 43);
const KEY_BG: Color = Color::Rgb(40, 46, 62);
const TOAST_BG: Color = Color::Rgb(19, 38, 27);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Codes,
    Devices,
}

#[derive(Clone)]
enum DeviceRow {
    Owner(Owner),
    /// A device in an owner's list; devices it met with a connection code
    /// (listed while its window is open) are not shown.
    Guest { owner: EndpointId, guest: Guest },
}

enum Modal {
    Rename(String),
    DeleteCode,
    DeleteDevice,
    KickGuest,
}

enum Undo {
    Code { code: Code, owners: Vec<Owner>, guests: BTreeMap<EndpointId, Vec<Guest>> },
    Owner { owner: Owner, guests: Vec<Guest> },
}

struct App {
    store: Store,
    urls: Vec<RelayUrl>,
    codes: Vec<Code>,
    owners: Vec<Owner>,
    guests: BTreeMap<EndpointId, Vec<Guest>>,
    kicked: Vec<Kicked>,
    status: Status,
    sel: usize,
    dsel: usize,
    focus: Focus,
    modal: Option<Modal>,
    undo: Vec<Undo>,
    toast: Option<(String, Instant, bool)>,
    /// The demo's temporary directory, removed on quit.
    demo: Option<PathBuf>,
}

pub fn run(cfg: &Config, demo: bool) -> Result<()> {
    let (store, urls, demo_dir) = if demo {
        let dir = std::env::temp_dir().join(format!("rc-relay-demo-{}", std::process::id()));
        let store = make_demo(&dir)?;
        (store, demo_urls(), Some(dir))
    } else {
        let store = Store::new(&cfg.state_dir);
        store.upgrade()?;
        let urls = cfg.saved_urls().context("start the relay once (`rc-relay serve`, which the container runs by default) before opening the UI")?;
        store.first_code()?;
        (store, urls, None)
    };
    let mut app = App {
        store,
        urls,
        codes: Vec::new(),
        owners: Vec::new(),
        guests: BTreeMap::new(),
        kicked: Vec::new(),
        status: Status::default(),
        sel: 0,
        dsel: 0,
        focus: Focus::Codes,
        modal: None,
        undo: Vec::new(),
        toast: None,
        demo: demo_dir,
    };
    app.reload()?;
    if !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        bail!("the management UI requires a terminal (docker exec -it rc-relay ui); use `rc-relay codes` for plain text output");
    }
    let mut term = ratatui::try_init().context("initialize terminal UI")?;
    let r = app.main_loop(&mut term);
    ratatui::restore();
    if let Some(d) = &app.demo {
        let _ = std::fs::remove_dir_all(d);
    }
    r
}

impl App {
    fn reload(&mut self) -> Result<()> {
        self.codes = self.store.codes()?;
        self.owners = self.store.owners()?;
        self.guests = self.store.guests()?;
        self.kicked = self.store.kicked()?;
        self.status = self.store.status().unwrap_or_default();
        self.sel = self.sel.min(self.codes.len().saturating_sub(1));
        let n = self.rows().len();
        self.dsel = self.dsel.min(n.saturating_sub(1));
        if n == 0 {
            self.focus = Focus::Codes;
        }
        Ok(())
    }

    fn code(&self) -> Option<&Code> {
        self.codes.get(self.sel)
    }

    fn rows(&self) -> Vec<DeviceRow> {
        let Some(c) = self.code() else { return Vec::new() };
        let owner_ids: HashSet<EndpointId> = self.owners.iter().map(|o| o.id).collect();
        let kicked_pairs: HashSet<(EndpointId, EndpointId)> = self.kicked.iter().map(|k| (k.owner, k.guest)).collect();
        let mut out = Vec::new();
        for o in self.owners.iter().filter(|o| o.code == c.n) {
            out.push(DeviceRow::Owner(o.clone()));
            let mut seen_guests = HashSet::new();
            if let Some(gs) = self.guests.get(&o.id) {
                for g in gs {
                    if g.kind != Kind::Temp && !owner_ids.contains(&g.id) && !kicked_pairs.contains(&(o.id, g.id)) && seen_guests.insert(g.id) {
                        out.push(DeviceRow::Guest { owner: o.id, guest: g.clone() });
                    }
                }
            }
        }
        out
    }

    fn count(&self, c: &Code) -> usize {
        self.owners.iter().filter(|o| o.code == c.n).count()
    }

    /// Whether the relay wrote its status lately (it writes every minute).
    fn running(&self) -> bool {
        self.demo.is_some() || unix_now().saturating_sub(self.status.written) < 90
    }

    fn online(&self) -> HashSet<EndpointId> {
        if self.running() { self.status.online.iter().copied().collect() } else { HashSet::new() }
    }

    fn toast(&mut self, text: impl Into<String>, ok: bool) {
        self.toast = Some((text.into(), Instant::now(), ok));
    }

    fn main_loop(&mut self, term: &mut ratatui::DefaultTerminal) -> Result<()> {
        let mut last_read = Instant::now();
        loop {
            term.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(500))?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
                && !self.key(term, k.code, k.modifiers)?
            {
                return Ok(());
            }
            if self.toast.as_ref().is_some_and(|t| t.1.elapsed() > Duration::from_secs(3)) {
                self.toast = None;
            }
            // Devices joining and going on- and offline, without a key press.
            if last_read.elapsed() > Duration::from_secs(2) && self.modal.is_none() {
                if let Err(e) = self.reload() {
                    self.toast(format!("Refresh failed: {e:#}"), false);
                }
                last_read = Instant::now();
            }
        }
    }

    /// False: quit.
    fn key(&mut self, term: &mut ratatui::DefaultTerminal, key: KeyCode, mods: KeyModifiers) -> Result<bool> {
        if mods.contains(KeyModifiers::CONTROL) && key == KeyCode::Char('c') {
            return Ok(false);
        }
        match self.modal.take() {
            Some(Modal::Rename(mut text)) => {
                match key {
                    KeyCode::Enter => {
                        let c = self.code().cloned().expect("a code is selected");
                        self.store.rename_code(c.n, text.trim())?;
                        self.reload()?;
                        let now = self.code().map(Code::shown_name).unwrap_or_default();
                        self.toast(format!("Renamed to \"{now}\""), true);
                    }
                    KeyCode::Esc => {}
                    KeyCode::Backspace => {
                        text.pop();
                        self.modal = Some(Modal::Rename(text));
                    }
                    KeyCode::Char(ch) => {
                        if text.chars().count() < 24 {
                            text.push(ch);
                        }
                        self.modal = Some(Modal::Rename(text));
                    }
                    _ => self.modal = Some(Modal::Rename(text)),
                }
                return Ok(true);
            }
            Some(m @ (Modal::DeleteCode | Modal::DeleteDevice | Modal::KickGuest)) => {
                if matches!(key, KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter) {
                    match m {
                        Modal::DeleteCode => {
                            let c = self.code().cloned().expect("a code is selected");
                            let owners: Vec<Owner> = self.owners.iter().filter(|o| o.code == c.n).cloned().collect();
                            let guests: BTreeMap<EndpointId, Vec<Guest>> = owners
                                .iter()
                                .filter_map(|o| self.guests.get(&o.id).map(|gs| (o.id, gs.clone())))
                                .collect();
                            let gone = self.store.delete_code(c.n)?;
                            self.undo.push(Undo::Code { code: c.clone(), owners, guests });
                            self.reload()?;
                            self.toast(
                                if gone.is_empty() {
                                    format!("Deleted \"{}\" (press u to undo)", c.shown_name())
                                } else {
                                    format!("Deleted \"{}\", {} device(s) removed (press u to undo)", c.shown_name(), gone.len())
                                },
                                true,
                            );
                        }
                        Modal::DeleteDevice => {
                            if let Some(DeviceRow::Owner(o)) = self.rows().get(self.dsel).cloned() {
                                let gs = self.guests.get(&o.id).cloned().unwrap_or_default();
                                self.store.remove_owner(&o.id)?;
                                self.undo.push(Undo::Owner { owner: o.clone(), guests: gs });
                                self.reload()?;
                                self.toast(format!("Removed {} (press u to undo)", shown_name(&o.name, o.id)), true);
                            }
                        }
                        Modal::KickGuest => {
                            if let Some(DeviceRow::Guest { owner, guest }) = self.rows().get(self.dsel).cloned() {
                                self.store.kick(owner, guest.id)?;
                                self.reload()?;
                                self.toast(format!("Removed {}", shown_name(&guest.name, guest.id)), true);
                            }
                        }
                        Modal::Rename(_) => {}
                    }
                }
                return Ok(true);
            }
            None => {}
        }
        let rows = self.rows();
        let n = rows.len();
        let left_n = self.codes.len();
        match key {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(false),
            KeyCode::Down | KeyCode::Char('j') => match self.focus {
                Focus::Codes if self.sel + 1 < left_n => {
                    self.sel += 1;
                    self.dsel = 0;
                }
                Focus::Devices if self.dsel + 1 < n => self.dsel += 1,
                _ => {}
            },
            KeyCode::Up | KeyCode::Char('k') => match self.focus {
                Focus::Codes if self.sel > 0 => {
                    self.sel -= 1;
                    self.dsel = 0;
                }
                Focus::Devices if self.dsel > 0 => self.dsel -= 1,
                _ => {}
            },
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = if self.focus == Focus::Codes && n > 0 { Focus::Devices } else { Focus::Codes };
            }
            KeyCode::Right | KeyCode::Char('l') if n > 0 => self.focus = Focus::Devices,
            KeyCode::Left | KeyCode::Char('h') => self.focus = Focus::Codes,
            KeyCode::Char('n') => {
                let c = self.store.new_code("")?;
                self.reload()?;
                self.sel = self.codes.iter().position(|x| x.n == c.n).unwrap_or(0);
                self.focus = Focus::Codes;
                self.toast(format!("Created \"{}\"; press r to rename", c.shown_name()), true);
            }
            KeyCode::Char('c') if self.code().is_some() => {
                if let Some(c) = self.code().cloned() {
                    let text = RelayCode { urls: self.urls.clone(), claim_key: c.key }.encode();
                    show_copy_line(term, &text, &c.shown_name())?;
                    self.toast(format!("Copied \"{}\"", c.shown_name()), true);
                }
            }
            KeyCode::Char('r') if self.code().is_some() => {
                self.modal = Some(Modal::Rename(self.code().map(|c| c.name.clone()).unwrap_or_default()));
            }
            KeyCode::Char('u') => {
                self.undo_last()?;
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if self.focus == Focus::Devices {
                    match rows.get(self.dsel) {
                        Some(DeviceRow::Owner(_)) => self.modal = Some(Modal::DeleteDevice),
                        Some(DeviceRow::Guest { .. }) => self.modal = Some(Modal::KickGuest),
                        None => {}
                    }
                } else if self.code().is_some() {
                    self.modal = Some(Modal::DeleteCode);
                }
            }
            _ => {}
        }
        Ok(true)
    }

    fn undo_last(&mut self) -> Result<()> {
        let Some(action) = self.undo.pop() else {
            return Ok(());
        };
        match action {
            Undo::Code { code, owners, guests } => {
                let restored = self.store.restore_code(&code, &owners, &guests)?;
                self.reload()?;
                self.sel = self.codes.iter().position(|x| x.n == restored.n).unwrap_or(0);
                self.focus = Focus::Codes;
                self.toast(format!("Restored \"{}\"", restored.shown_name()), true);
            }
            Undo::Owner { owner, guests } => {
                if !self.codes.iter().any(|c| c.n == owner.code) {
                    self.toast("Code no longer exists; undo the code deletion first", false);
                    return Ok(());
                }
                self.store.restore_owner(&owner, &guests)?;
                self.reload()?;
                self.toast(format!("Restored {}", shown_name(&owner.name, owner.id)), true);
            }
        }
        Ok(())
    }

    fn draw(&self, f: &mut Frame) {
        let area = f.area().inner(Margin::new(1, 0));
        let [head, _, body, _, code, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(6),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_head(f, head);
        let [left, right] = Layout::horizontal([Constraint::Percentage(34), Constraint::Fill(1)]).spacing(1).areas(body);
        self.draw_codes(f, left);
        self.draw_devices(f, right);
        self.draw_code(f, code);
        self.draw_keys(f, keys);
        if let Some(m) = &self.modal {
            self.draw_modal(f, m);
        }
    }

    fn draw_head(&self, f: &mut Frame, area: Rect) {
        let hosts: Vec<String> = self
            .urls
            .iter()
            .map(|u| format!("{}{}", u.host_str().unwrap_or("?"), u.port().map(|p| format!(":{p}")).unwrap_or_default()))
            .collect();
        let state = if self.running() {
            let up = if self.status.started > 0 { format!(" · up {}", ago(unix_now().saturating_sub(self.status.started))) } else { String::new() };
            vec![Span::styled("● ", Style::new().fg(GREEN)), Span::styled(format!("Running · {}{up}", hosts.join(" · ")), Style::new().fg(DIM))]
        } else {
            vec![Span::styled("● ", Style::new().fg(RED)), Span::styled(format!("Relay stopped · {}", hosts.join(" · ")), Style::new().fg(DIM))]
        };
        let left = Line::from(vec![
            Span::styled("rc-relay", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(if self.demo.is_some() { "  Self-hosted Relay · Demo" } else { "  Self-hosted Relay" }, Style::new().fg(DIM)),
        ]);
        let right = Line::from(state).right_aligned();
        let w = left.width() as u16 + 2;
        let [l, r] = Layout::horizontal([Constraint::Length(w), Constraint::Fill(1)]).areas(area);
        f.render_widget(left, l);
        f.render_widget(right, r);
    }

    fn panel<'a>(&self, title: String, focused: bool) -> Block<'a> {
        let c = if focused { ACCENT } else { LINE };
        Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(c))
            .title(Span::styled(format!(" {title} "), Style::new().fg(if focused { ACCENT } else { DIM })))
    }

    fn row_style(&self, selected: bool, focused: bool) -> Style {
        match (selected, focused) {
            (true, true) => Style::new().bg(SEL).fg(FG),
            (true, false) => Style::new().bg(SEL_IDLE).fg(FG),
            _ => Style::new().fg(FG),
        }
    }

    fn draw_codes(&self, f: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Codes;
        let block = self.panel("Codes".into(), focused);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if self.codes.is_empty() {
            let p = Paragraph::new(vec![
                Line::from(""),
                Line::from(vec![Span::styled(" No codes. Press ", Style::new().fg(DIM)), Span::styled("n", Style::new().fg(FG)), Span::styled(" to add", Style::new().fg(DIM))]),
            ])
            .wrap(Wrap { trim: false });
            f.render_widget(p, inner);
            return;
        }
        let top = self.sel.saturating_sub(inner.height.saturating_sub(1) as usize);
        for (i, c) in self.codes.iter().enumerate().skip(top).take(inner.height as usize) {
            let y = inner.y + (i - top) as u16;
            let row = Rect::new(inner.x, y, inner.width, 1);
            let sel = i == self.sel;
            let style = self.row_style(sel, focused);
            f.render_widget(Block::new().style(style), row);
            let bar = if sel && focused { Span::styled("▌", Style::new().fg(ACCENT)) } else { Span::raw(" ") };
            let n = self.count(c);
            let count = if n == 1 { "1 device ".to_string() } else { format!("{n} devices ") };
            let name_w = (inner.width as usize).saturating_sub(count.len() + 3);
            let line = Line::from(vec![bar, Span::raw(" "), Span::raw(fit(&c.shown_name(), name_w))]).style(style);
            f.render_widget(line, row);
            f.render_widget(Line::from(Span::styled(count, Style::new().fg(if sel && focused { Color::Rgb(159, 180, 255) } else { DIM }))).right_aligned(), row);
        }
    }

    fn draw_devices(&self, f: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Devices;
        let title = self.code().map_or_else(|| "Devices".to_string(), |c| format!("Devices · {}", c.shown_name()));
        let block = self.panel(title, focused);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let Some(_) = self.code() else { return };
        let rows = self.rows();
        if rows.is_empty() {
            let p = Paragraph::new(vec![
                Line::from(""),
                Line::styled(" No devices have joined with this code yet.", Style::new().fg(DIM)),
                Line::from(vec![Span::styled(" Press c to copy the code and paste it into ", Style::new().fg(DIM)), Span::styled("Settings -> Private Relays", Style::new().fg(FG))]),
                Line::styled(" That device will appear here once connected.", Style::new().fg(DIM)),
            ])
            .wrap(Wrap { trim: false });
            f.render_widget(p, inner);
            return;
        }
        let online = self.online();
        let top = self.dsel.saturating_sub(inner.height.saturating_sub(1) as usize);
        for (i, item) in rows.iter().enumerate().skip(top).take(inner.height as usize) {
            let y = inner.y + (i - top) as u16;
            let row = Rect::new(inner.x, y, inner.width, 1);
            let sel = focused && i == self.dsel;
            let style = self.row_style(sel, focused);
            f.render_widget(Block::new().style(style), row);
            let bar = if sel { Span::styled("▌", Style::new().fg(ACCENT)) } else { Span::raw(" ") };
            let right_w = 12 + 12;
            match item {
                DeviceRow::Owner(o) => {
                    let on = online.contains(&o.id);
                    let when = if on {
                        "Online".to_string()
                    } else {
                        match self.status.seen.get(&o.id) {
                            Some(t) => format!("{} ago", ago(unix_now().saturating_sub(*t))),
                            None => "Offline".to_string(),
                        }
                    };
                    let id = o.id.fmt_short().to_string();
                    let name_w = (inner.width as usize).saturating_sub(right_w + 4);
                    let dot = if on { Span::styled("● ", Style::new().fg(GREEN)) } else { Span::styled("○ ", Style::new().fg(DIM)) };
                    f.render_widget(Line::from(vec![bar, dot, Span::raw(fit(&shown_name(&o.name, o.id), name_w))]).style(style), row);
                    let tail = Line::from(vec![
                        Span::styled(format!("{id:<12}"), Style::new().fg(DIM)),
                        Span::styled(format!("{} ", pad(&when, 10, true)), Style::new().fg(if on { GREEN } else { DIM })),
                    ])
                    .right_aligned();
                    f.render_widget(tail, row);
                }
                DeviceRow::Guest { guest, .. } => {
                    let (id, name) = (&guest.id, &guest.name);
                    let on = online.contains(id);
                    let (tag, tag_fg) = match guest.kind {
                        Kind::Mine if guest.form == crate::api::FORM_TABLET => ("My Tablet", CYAN),
                        Kind::Mine if guest.form == crate::api::FORM_PHONE => ("My Phone", CYAN),
                        Kind::Mine if guest.phone => ("My Mobile", CYAN),
                        Kind::Mine if guest.form == crate::api::FORM_LAPTOP => ("My Laptop", CYAN),
                        Kind::Mine => ("My PC", CYAN),
                        Kind::Trusted => ("Trusted", GUEST_FG),
                        Kind::Unknown | Kind::Temp => ("Guest", DIM),
                    };
                    let when = if on {
                        "Online".to_string()
                    } else {
                        match self.status.seen.get(id) {
                            Some(t) => format!("{} ago", ago(unix_now().saturating_sub(*t))),
                            None => String::new(),
                        }
                    };
                    let sid = id.fmt_short().to_string();
                    let name_w = (inner.width as usize).saturating_sub(right_w + 12 + 8);
                    let dot = if on { Span::styled("● ", Style::new().fg(GREEN)) } else { Span::styled("○ ", Style::new().fg(DIM)) };
                    f.render_widget(
                        Line::from(vec![
                            bar,
                            Span::styled("  └ ", Style::new().fg(DIM)),
                            dot,
                            Span::styled(fit(&shown_name(name, *id), name_w), Style::new().fg(GUEST_FG)),
                        ])
                        .style(style),
                        row,
                    );
                    let tail = Line::from(vec![
                        Span::styled(pad(tag, 12, false), Style::new().fg(tag_fg)),
                        Span::styled(format!("{sid:<12}"), Style::new().fg(DIM)),
                        Span::styled(format!("{} ", pad(&when, 10, true)), Style::new().fg(if on { GREEN } else { DIM })),
                    ])
                    .right_aligned();
                    f.render_widget(tail, row);
                }
            }
        }
    }

    fn draw_code(&self, f: &mut Frame, area: Rect) {
        let code_block = |title: String| {
            Block::new()
                .borders(Borders::TOP | Borders::BOTTOM)
                .border_style(Style::new().fg(LINE))
                .title(Span::styled(format!(" {title} "), Style::new().fg(DIM)))
        };
        let Some(c) = self.code() else {
            let block = code_block("Relay Code".into());
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(Line::styled("Press n to create a relay code", Style::new().fg(DIM)), inner);
            return;
        };
        let block = code_block(format!("Relay Code · {}", c.shown_name()));
        let inner = block.inner(area);
        f.render_widget(block, area);
        let text = RelayCode { urls: self.urls.clone(), claim_key: c.key }.encode();
        let preview = short_code(&text);
        f.render_widget(
            Line::from(vec![
                Span::styled(preview, Style::new().fg(CYAN)),
                Span::styled("   Press ", Style::new().fg(DIM)),
                Span::styled("c", Style::new().fg(FG)),
                Span::styled(" to copy / expand (shared by group)", Style::new().fg(DIM)),
            ]),
            inner,
        );
    }

    fn draw_keys(&self, f: &mut Frame, area: Rect) {
        let key = |k: &'static str, what: &'static str| {
            vec![Span::styled(format!(" {k} "), Style::new().fg(FG).bg(KEY_BG)), Span::styled(format!(" {what} "), Style::new().fg(DIM))]
        };
        let rows = self.rows();
        let can_del = if self.focus == Focus::Devices {
            !rows.is_empty()
        } else {
            self.code().is_some()
        };
        let mut pairs = vec![("↑↓", "Nav"), ("Tab", "Panel"), ("n", "New")];
        if self.code().is_some() {
            pairs.push(("c", "Copy"));
            pairs.push(("r", "Rename"));
        }
        if can_del {
            pairs.push(("d", "Delete"));
        }
        if !self.undo.is_empty() {
            pairs.push(("u", "Undo"));
        }
        pairs.push(("q", "Quit"));
        let line: Vec<Span> = pairs.into_iter().flat_map(|(k, w)| key(k, w)).collect();
        f.render_widget(Line::from(line), area);
        if let Some((t, _, ok)) = &self.toast {
            let text = format!(" {} {t} ", if *ok { "✓" } else { "!" });
            let w = Line::from(text.as_str()).width() as u16;
            let r = Rect::new(area.right().saturating_sub(w), area.y, w.min(area.width), 1);
            f.render_widget(Clear, r);
            f.render_widget(Line::styled(text, Style::new().fg(if *ok { GREEN } else { RED }).bg(TOAST_BG)), r);
        }
    }

    fn draw_modal(&self, f: &mut Frame, m: &Modal) {
        // Everything behind goes dim.
        let area = f.area();
        let buf = f.buffer_mut();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(c) = buf.cell_mut((x, y)) {
                    c.set_style(Style::new().fg(Color::Rgb(58, 62, 72)).bg(Color::Reset));
                }
            }
        }
        let rows = self.rows();
        let (title, color, body, keys): (String, Color, Vec<Line>, Vec<(&str, &str)>) = match m {
            Modal::Rename(text) => {
                let c = self.code().map(Code::shown_name).unwrap_or_default();
                (
                    format!("Rename \"{c}\""),
                    ACCENT,
                    vec![
                        Line::styled("Label for your reference only; leave blank for \"Code N\"", Style::new().fg(DIM)),
                        Line::from(""),
                        Line::from(vec![Span::styled(" ", Style::new()), Span::styled(text.clone(), Style::new().fg(FG)), Span::styled("▏", Style::new().fg(ACCENT))]),
                    ],
                    vec![("Enter", "Save"), ("Esc", "Cancel")],
                )
            }
            Modal::DeleteCode => {
                let c = self.code().expect("a code is selected");
                let n = self.count(c);
                (
                    format!("Delete \"{}\"?", c.shown_name()),
                    RED,
                    vec![
                        Line::styled(if n > 0 { format!("Revokes code; {n} device(s) below will lose relay access.") } else { "This relay code will be revoked.".to_string() }, Style::new().fg(FG)),
                        Line::styled("Press u in the main view to undo.", Style::new().fg(DIM)),
                    ],
                    vec![("y/Enter", "Delete"), ("n", "Cancel")],
                )
            }
            Modal::DeleteDevice => {
                let name = match rows.get(self.dsel) {
                    Some(DeviceRow::Owner(o)) => shown_name(&o.name, o.id),
                    _ => String::new(),
                };
                (
                    format!("Remove {name}?"),
                    RED,
                    vec![
                        Line::styled("The relay will immediately stop forwarding for it.", Style::new().fg(FG)),
                        Line::styled("It can rejoin with this group's code; press u to undo.", Style::new().fg(DIM)),
                    ],
                    vec![("y/Enter", "Remove"), ("n", "Cancel")],
                )
            }
            Modal::KickGuest => {
                let name = match rows.get(self.dsel) {
                    Some(DeviceRow::Guest { guest, .. }) => shown_name(&guest.name, guest.id),
                    _ => String::new(),
                };
                (
                    format!("Remove guest {name}?"),
                    RED,
                    vec![
                        Line::styled("Stops relay forwarding immediately and notifies", Style::new().fg(FG)),
                        Line::styled("the owner to drop it so both devices unpair.", Style::new().fg(FG)),
                        Line::styled("Cannot be undone; send a new invite to reconnect.", Style::new().fg(DIM)),
                    ],
                    vec![("y/Enter", "Remove"), ("n", "Cancel")],
                )
            }
        };
        let w = 62.min(area.width.saturating_sub(4));
        let h = (body.len() as u16 + 6).min(area.height);
        let r = Rect::new(area.x + (area.width.saturating_sub(w)) / 2, area.y + (area.height.saturating_sub(h)) / 2, w, h);
        f.render_widget(Clear, r);
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(color))
            .title(Span::styled(format!(" {title} "), Style::new().fg(color).add_modifier(Modifier::BOLD)))
            .padding(ratatui::widgets::Padding::new(2, 2, 1, 0));
        let inner = block.inner(r);
        f.render_widget(block, r);
        let mut lines = body;
        lines.push(Line::from(""));
        lines.push(Line::from(keys.into_iter().flat_map(|(k, w)| [Span::styled(format!(" {k} "), Style::new().fg(FG).bg(KEY_BG)), Span::styled(format!(" {w}   "), Style::new().fg(DIM))]).collect::<Vec<_>>()));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

fn shown_name(name: &str, id: EndpointId) -> String {
    if name.is_empty() { format!("Device {}", id.fmt_short()) } else { name.to_string() }
}

fn short_code(text: &str) -> String {
    if text.len() <= 30 {
        text.to_string()
    } else {
        format!("{}…{}", &text[..18], &text[text.len() - 10..])
    }
}

/// Clears the alternate screen in place and prints `text` as one plain
/// unwrapped line (leaving the outer shell scrollback clean and letting web
/// consoles triple-click it with zero newlines/spaces) plus OSC 52 copy.
fn show_copy_line(term: &mut ratatui::DefaultTerminal, text: &str, label: &str) -> Result<()> {
    use std::io::Write;
    use ratatui::crossterm::{
        cursor::{Hide, MoveTo, Show},
        execute,
        terminal::{Clear, ClearType, disable_raw_mode, enable_raw_mode},
    };
    let mut out = std::io::stdout();
    let _ = disable_raw_mode();
    let _ = execute!(out, Clear(ClearType::All), MoveTo(0, 0), Show);
    copy_osc52(text);
    println!(" Full relay code for \"{label}\"\n");
    println!("\x1b[36m{text}\x1b[0m\n");
    println!(" Copied via OSC 52 if your terminal supports it (paste with Ctrl+V).");
    println!(" In a web console, triple-click the cyan line above and press Ctrl+Insert (or right-click -> Copy).\n");
    println!(" Press Space / Enter / Esc to return...");
    let _ = out.flush();
    let _ = enable_raw_mode();
    loop {
        if let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
            && matches!(k.code, KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q'))
        {
            break;
        }
    }
    let _ = execute!(out, Hide);
    term.clear()?;
    Ok(())
}

/// Copies `text` to the terminal's clipboard via OSC 52 (supported by Windows
/// Terminal, xterm.js, iTerm2, etc., even over SSH / `docker exec`).
fn copy_osc52(text: &str) {
    use std::io::Write;
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = text.as_bytes();
    let mut b64 = String::with_capacity(b.len().div_ceil(3) * 4);
    for chunk in b.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        b64.push(T[((n >> 18) & 63) as usize] as char);
        b64.push(T[((n >> 12) & 63) as usize] as char);
        b64.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        b64.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "\x1b]52;c;{b64}\x07");
    let _ = out.flush();
}

/// `text` cut to `w` columns (CJK characters take two).
fn fit(text: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cw = Span::raw(ch.to_string()).width();
        if used + cw > w {
            if used < w {
                out.push('…');
            }
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

/// `text` padded with spaces to `w` columns, on the left (`right`: aligned right) or the right.
fn pad(text: &str, w: usize, right: bool) -> String {
    let fill = " ".repeat(w.saturating_sub(Span::raw(text).width()));
    if right { format!("{fill}{text}") } else { format!("{text}{fill}") }
}

/// A span of seconds as people say it.
fn ago(secs: u64) -> String {
    match secs {
        0..60 => "1m".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn demo_urls() -> Vec<RelayUrl> {
    ["https://203.0.113.7:7843/?rc-cert=demo", "https://[2001:db8::7]:7843/?rc-cert=demo"].iter().map(|u| u.parse().expect("valid")).collect()
}

/// Made-up codes and devices to try the screen with.
fn make_demo(dir: &std::path::Path) -> Result<Store> {
    let _ = std::fs::remove_dir_all(dir);
    let store = Store::new(dir);
    let key = |n: u8| iroh_base::SecretKey::from_bytes(&[n; 32]).public();
    let mine = store.new_code("")?;
    let home = store.new_code("Parents")?;
    store.new_code("")?;
    store.join(key(1), mine.n, "DESKTOP")?;
    store.join(key(2), mine.n, "laptop")?;
    store.join(key(3), home.n, "DAD-PC")?;
    store.set_guests(
        &key(1),
        &[
            Guest::new(key(4), "Friend Laptop", Kind::Trusted),
            Guest::new(key(5), "Study PC", Kind::Mine),
            Guest::new(key(8), "OPPO PFEM10", Kind::Mine).with_phone(true),
            Guest::new(key(6), "Cousin Phone", Kind::Temp),
        ],
    )?;
    let now = unix_now();
    store.set_status(&Status {
        started: now - 3 * 86_400,
        written: now,
        online: vec![key(1), key(3), key(4), key(7)],
        seen: [(key(2), now - 3 * 86_400), (key(5), now - 7200)].into_iter().collect(),
        meets: vec![crate::state::ActiveMeet { owner: key(3), guest: key(7), name: "Cousin Phone".into() }],
    })?;
    Ok(store)
}
