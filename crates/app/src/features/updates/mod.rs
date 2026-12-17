//! Updates: checks GitHub for a newer release (at startup, then every 6 hours), warns once
//! per version (toast), shows its release notes, and on request downloads it, swaps the
//! binaries in place and restarts. After an update, the first start shows "What's new" from
//! the CHANGELOG embedded in the new build. That dialog (also opened from the version label)
//! can check for a newer release right away.
//!
//! `TCANVAS_NO_UPDATE_CHECK=1` turns the check off; tests turn it off through `Config`.

pub mod changelog;
pub mod install;
pub mod release;
pub mod version;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use egui::{Button, Id, Modal, Panel, RichText, ScrollArea, Sense, Ui, Vec2, vec2};
use serde::{Deserialize, Serialize};

use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets;
use changelog::{Line, Section};
use release::Release;

const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const STATE_FILE: &str = "updates.json";

enum Msg {
    Checked(Vec<Release>),
    /// The answer to a check the user asked for.
    CheckedNow(Result<Vec<Release>, String>),
    Installed(Result<PathBuf, String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Idle,
    /// Downloading and swapping this version.
    Installing(String),
    /// Installed: relaunch this exe at the end of the frame.
    Ready(PathBuf),
    Restarting,
    Failed {
        version: String,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    /// Before updating: the notes of every pending release.
    ReleaseNotes,
    /// The notes of the running version (after an update, or from the version label).
    WhatsNew(Vec<Section>),
}

/// A check asked for from the "What's new" dialog.
#[derive(Clone, Debug, PartialEq)]
pub enum ManualCheck {
    Checking,
    UpToDate,
    Failed(String),
}

/// What is going on, with a spinner (alone when `collapsed`, the text on hover).
fn busy(ui: &mut Ui, collapsed: bool, text: &str) {
    if collapsed {
        ui.spinner().on_hover_text(text);
        return;
    }
    ui.horizontal(|ui| {
        ui.spinner();
        ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT_DIM)).truncate());
    });
}

/// Fetches the published releases (GitHub; tests swap it out).
pub type Fetcher = Arc<dyn Fn() -> Result<Vec<Release>, String> + Send + Sync>;

/// What the app remembers between runs (`updates.json` in the config folder).
#[derive(Serialize, Deserialize, Default)]
struct State {
    /// The version that last ran: a newer one is an update to show "What's new" for.
    last_seen_version: Option<String>,
}

pub struct Updates {
    ctx: egui::Context,
    /// The running build's version (`shell::version::current()`).
    running: String,
    /// Newer releases, newest first (empty: up to date).
    pending: Vec<Release>,
    phase: Phase,
    pub dialog: Option<Dialog>,
    /// The version a toast was already shown for.
    notified: Option<String>,
    manual: Option<ManualCheck>,
    fetch: Fetcher,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Updates {
    /// `check`: look for releases on GitHub and clean up after a previous update.
    pub fn new(ctx: egui::Context, config_dir: &Path, running: &str, check: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let dialog = whats_new_since_last_run(config_dir, running).map(Dialog::WhatsNew);
        if check {
            if let Some(dir) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.to_path_buf())) {
                std::thread::spawn(move || install::cleanup_old(&dir));
            }
            if std::env::var_os("TCANVAS_NO_UPDATE_CHECK").is_none_or(|v| v.is_empty() || v == "0") {
                spawn_checker(ctx.clone(), tx.clone());
            }
        }
        Self { ctx, running: running.to_string(), pending: Vec::new(), phase: Phase::Idle, dialog, notified: None, manual: None, fetch: Arc::new(install::fetch_releases), tx, rx }
    }

    pub fn pending(&self) -> &[Release] {
        &self.pending
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn manual_check(&self) -> Option<&ManualCheck> {
        self.manual.as_ref()
    }

    /// Replaces the GitHub query used by "Check for updates" (tests).
    pub fn set_fetcher(&mut self, fetch: impl Fn() -> Result<Vec<Release>, String> + Send + Sync + 'static) {
        self.fetch = Arc::new(fetch);
    }

    /// Looks for a newer release now, in the background; `poll` picks up the answer.
    pub fn check_now(&mut self) {
        if self.manual == Some(ManualCheck::Checking) {
            return;
        }
        self.manual = Some(ManualCheck::Checking);
        let (tx, ctx, fetch) = (self.tx.clone(), self.ctx.clone(), self.fetch.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::CheckedNow(fetch()));
            ctx.request_repaint();
        });
    }

    /// Pretends to run `version` (screenshots: images must not change on every release).
    pub fn pin_running_version(&mut self, version: &str) {
        self.running = version.to_string();
    }

    /// Hands releases over as if GitHub had answered (tests, screenshots).
    pub fn offer(&self, releases: Vec<Release>) {
        let _ = self.tx.send(Msg::Checked(releases));
    }

    pub fn poll(&mut self, events: &mut Vec<Event>) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Checked(list) => {
                    self.pending = release::pending(list, &self.running, cfg!(windows));
                    if let Some(latest) = self.pending.first()
                        && self.notified.as_ref() != Some(&latest.version)
                        && self.phase == Phase::Idle
                    {
                        self.notified = Some(latest.version.clone());
                        events.push(Event::UpdateAvailable(latest.version.clone()));
                    }
                }
                Msg::CheckedNow(Ok(list)) => {
                    // The user is looking at the dialog: show the notes instead of a toast.
                    self.pending = release::pending(list, &self.running, cfg!(windows));
                    match self.pending.first() {
                        Some(latest) => {
                            self.notified = Some(latest.version.clone());
                            self.manual = None;
                            if matches!(self.dialog, Some(Dialog::WhatsNew(_))) && self.phase == Phase::Idle {
                                self.dialog = Some(Dialog::ReleaseNotes);
                            }
                        }
                        None => self.manual = Some(ManualCheck::UpToDate),
                    }
                }
                Msg::CheckedNow(Err(error)) => {
                    eprintln!("update check failed: {error}");
                    self.manual = Some(ManualCheck::Failed(error));
                }
                Msg::Installed(Ok(exe)) => self.phase = Phase::Ready(exe),
                Msg::Installed(Err(error)) => {
                    let version = match &self.phase {
                        Phase::Installing(v) => v.clone(),
                        _ => String::new(),
                    };
                    eprintln!("update to {version} failed: {error}");
                    self.phase = Phase::Failed { version, error };
                }
            }
        }
    }

    /// Once the new build is in place: `save` (layout), start it, close this one.
    pub fn restart_when_ready(&mut self, ctx: &egui::Context, save: impl FnOnce()) {
        let Phase::Ready(exe) = &self.phase else { return };
        let exe = exe.clone();
        save();
        match install::relaunch(&exe) {
            Ok(()) => {
                self.phase = Phase::Restarting;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.phase = Phase::Failed { version: self.pending.first().map(|r| r.version.clone()).unwrap_or_default(), error: e.to_string() },
        }
    }

    pub fn handle(&mut self, ev: &Event) {
        if matches!(ev, Event::ShowReleaseNotes) && !self.pending.is_empty() {
            self.dialog = Some(Dialog::ReleaseNotes);
        }
    }

    fn start_install(&mut self) {
        let Some(latest) = self.pending.first().cloned() else { return };
        self.phase = Phase::Installing(latest.version.clone());
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Installed(install::install(&latest)));
            ctx.request_repaint();
        });
    }

    /// The version label at the bottom of the rail (`shown`: what it displays).
    pub fn version_ui(&mut self, ui: &mut Ui, shown: &str) {
        let text = RichText::new(format!("v{shown}")).size(13.0).color(theme::TEXT_DIM);
        // Cut when it is long (a development build names its commit).
        let label = ui.add(egui::Label::new(text).truncate().sense(Sense::click())).on_hover_text(format!("v{shown} · {}", t().version_hint));
        if label.clicked() {
            if self.manual != Some(ManualCheck::Checking) {
                self.manual = None;
            }
            self.dialog = Some(Dialog::WhatsNew(changelog::history(changelog::EMBEDDED, &self.running)));
        }
    }

    /// A row above the rail's footer, only when there is something to say: an update is out, being
    /// installed, or failed. `collapsed`: its icon alone.
    pub fn rail_ui(&mut self, ui: &mut Ui, collapsed: bool) {
        if self.phase == Phase::Idle && self.pending.is_empty() {
            return;
        }
        let frame = egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin::symmetric(8, 6));
        Panel::bottom("rail-update").resizable(false).show_separator_line(!collapsed).frame(frame).show(ui, |ui| {
            ui.vertical_centered(|ui| self.state_ui(ui, collapsed));
        });
    }

    fn state_ui(&mut self, ui: &mut Ui, collapsed: bool) {
        let size = if collapsed { Vec2::splat(38.0) } else { vec2(ui.available_width(), 32.0) };
        match self.phase.clone() {
            Phase::Idle => {
                let Some(latest) = self.pending.first() else { return };
                let label = (t().update_button)(&latest.version);
                let button = widgets::primary(Some(Icon::Update), if collapsed { "" } else { &label }).min_size(size);
                if widgets::named(ui.add(button), &label).on_hover_text(format!("{label} · {}", t().update_button_hint)).clicked() {
                    self.dialog = Some(Dialog::ReleaseNotes);
                }
            }
            Phase::Installing(v) => busy(ui, collapsed, &(t().update_installing)(&v)),
            Phase::Ready(_) | Phase::Restarting => busy(ui, collapsed, t().update_restarting),
            Phase::Failed { version, error } => {
                let mark = icons::atom(Icon::Warning, widgets::ICON, Some(theme::FAILED));
                let button = if collapsed { Button::new(mark) } else { Button::new((mark, RichText::new(t().update_failed).color(theme::FAILED))) };
                let resp = widgets::named(ui.add(button.frame_when_inactive(false).min_size(size)), t().update_failed);
                if resp.on_hover_text((t().update_failed_hint)(&error)).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(release::release_page(&version)));
                }
            }
        }
    }

    pub fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.clone() else { return };
        let mut close = false;
        let modal = Modal::new(Id::unique("update-dialog")).show(ctx, |ui| {
            ui.set_width(520.0);
            match &dialog {
                Dialog::ReleaseNotes => {
                    let Some(latest) = self.pending.first() else {
                        close = true;
                        return;
                    };
                    ui.label(RichText::new((t().update_title)(&latest.version)).family(fonts::strong()).size(16.0));
                    ui.label(RichText::new((t().update_running)(&version::base(&self.running))).color(theme::TEXT_DIM));
                    ui.add_space(6.0);
                    let sections: Vec<Section> = self.pending.iter().map(|r| Section { version: r.version.clone(), body: r.notes.clone() }).collect();
                    notes_ui(ui, &sections);
                    ui.add_space(6.0);
                    ui.label(RichText::new(t().update_restart_note).small().color(theme::TEXT_DIM));
                    ui.add_space(6.0);
                    let page = latest.page.clone();
                    ui.horizontal(|ui| {
                        let go = widgets::primary(None, t().update_now);
                        if ui.add(go).clicked() {
                            self.start_install();
                            close = true;
                        }
                        if ui.button(t().update_later).clicked() {
                            close = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.hyperlink_to(t().release_page, page));
                    });
                }
                Dialog::WhatsNew(sections) => {
                    ui.label(RichText::new((t().whats_new_title)(&version::base(&self.running))).family(fonts::strong()).size(16.0));
                    ui.add_space(6.0);
                    if sections.is_empty() {
                        ui.label(RichText::new(t().no_release_notes).color(theme::TEXT_DIM));
                    } else {
                        notes_ui(ui, sections);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(t().close).clicked() {
                            close = true;
                        }
                        let checking = self.manual == Some(ManualCheck::Checking);
                        if ui.add_enabled(!checking, egui::Button::new(t().check_updates)).clicked() {
                            self.check_now();
                        }
                        match &self.manual {
                            Some(ManualCheck::Checking) => {
                                ui.spinner();
                                ui.label(RichText::new(t().checking_updates).color(theme::TEXT_DIM));
                            }
                            Some(ManualCheck::UpToDate) => {
                                ui.label(RichText::new(t().up_to_date).color(theme::TEXT_DIM));
                            }
                            Some(ManualCheck::Failed(error)) => {
                                let red = theme::FAILED;
                                ui.label(RichText::new(t().check_failed).color(red)).on_hover_text(error.as_str());
                            }
                            None => {}
                        }
                    });
                }
            }
        });
        if close || modal.should_close() {
            self.dialog = None;
        }
    }
}

fn notes_ui(ui: &mut egui::Ui, sections: &[Section]) {
    ScrollArea::vertical().max_height((ui.ctx().content_rect().height() * 0.6).max(240.0)).auto_shrink([false, true]).show(ui, |ui| {
        for (k, s) in sections.iter().enumerate() {
            if k > 0 {
                ui.add_space(8.0);
            }
            ui.label(RichText::new(format!("v{}", s.version)).family(fonts::strong()).size(15.0).color(theme::FOCUS));
            let lines = changelog::lines(&s.body);
            if lines.is_empty() {
                ui.label(RichText::new(t().no_release_notes).color(theme::TEXT_DIM));
            }
            for line in lines {
                match line {
                    Line::Heading(h) => {
                        ui.add_space(4.0);
                        ui.label(RichText::new(h).family(fonts::strong()).color(theme::TEXT));
                    }
                    Line::Bullet(b) => {
                        ui.label(RichText::new(format!("•  {b}")).color(theme::TEXT));
                    }
                    Line::Text(p) => {
                        ui.label(RichText::new(p).color(theme::TEXT));
                    }
                }
            }
        }
    });
}

fn spawn_checker(ctx: egui::Context, tx: Sender<Msg>) {
    std::thread::spawn(move || {
        loop {
            match install::fetch_releases() {
                Ok(list) => {
                    if tx.send(Msg::Checked(list)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                Err(e) => eprintln!("update check failed: {e}"),
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// Records the running version and returns the CHANGELOG sections since the previous run when
/// this is the first start after an update. First run ever: nothing to show.
fn whats_new_since_last_run(config_dir: &Path, running: &str) -> Option<Vec<Section>> {
    let path = config_dir.join(STATE_FILE);
    let mut state: State = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let previous = state.last_seen_version.clone();
    let current = version::base(running);
    if previous.as_deref() != Some(current.as_str()) && version::parse(&current).is_some() {
        state.last_seen_version = Some(current);
        let _ = std::fs::create_dir_all(config_dir);
        if let Err(e) = std::fs::write(&path, serde_json::to_vec_pretty(&state).expect("state serializes")) {
            eprintln!("{}: {e}", path.display());
        }
    }
    let previous = previous?;
    if !version::is_newer(running, &previous) {
        return None;
    }
    let sections = changelog::sections_between(changelog::EMBEDDED, Some(&previous), running);
    (!sections.is_empty()).then_some(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tcanvas-updates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn release(v: &str) -> Release {
        let file = release::asset_name(cfg!(windows), v);
        Release {
            version: v.into(),
            notes: format!("### Added\n\n- Thing in {v}"),
            page: release::release_page(v),
            assets: [file.as_str(), release::SUMS].iter().map(|n| release::Asset { name: n.to_string(), url: format!("https://x/{n}") }).collect(),
        }
    }

    #[test]
    fn whats_new_shows_once_after_an_update_and_never_on_first_run() {
        let dir = temp("seen");
        assert_eq!(whats_new_since_last_run(&dir, "0.1.0"), None, "first run");
        let after = whats_new_since_last_run(&dir, "0.1.1").expect("updated from 0.1.0");
        assert_eq!(after.iter().map(|s| s.version.as_str()).collect::<Vec<_>>(), ["0.1.1"]);
        assert_eq!(whats_new_since_last_run(&dir, "0.1.1"), None, "only once");
        assert_eq!(whats_new_since_last_run(&dir, "0.1.1+2-gabcdef0"), None, "a dev build of the same release");
        assert_eq!(whats_new_since_last_run(&dir, "0.1.0"), None, "a downgrade");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_is_announced_once_per_version() {
        let dir = temp("notify");
        let mut u = Updates::new(egui::Context::default(), &dir, "0.1.0", false);
        let mut events = vec![];
        u.offer(vec![release("0.1.1")]);
        u.poll(&mut events);
        u.offer(vec![release("0.1.1")]);
        u.poll(&mut events);
        assert!(matches!(events.as_slice(), [Event::UpdateAvailable(v)] if v == "0.1.1"));
        u.offer(vec![release("0.1.1"), release("0.2.0")]);
        u.poll(&mut events);
        assert_eq!(events.len(), 2);
        assert_eq!(u.pending().iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["0.2.0", "0.1.1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_newer_nothing_shown() {
        let dir = temp("none");
        let mut u = Updates::new(egui::Context::default(), &dir, "0.2.0", false);
        let mut events = vec![];
        u.offer(vec![release("0.1.1")]);
        u.poll(&mut events);
        assert!(events.is_empty() && u.pending().is_empty());
        u.handle(&Event::ShowReleaseNotes);
        assert_eq!(u.dialog, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Polls until the background check has answered.
    fn wait_for_check(u: &mut Updates, events: &mut Vec<Event>) {
        for _ in 0..200 {
            u.poll(events);
            if u.manual_check() != Some(&ManualCheck::Checking) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the check never answered");
    }

    #[test]
    fn checking_now_opens_the_notes_of_a_newer_release_without_a_toast() {
        let dir = temp("now-newer");
        let mut u = Updates::new(egui::Context::default(), &dir, "0.1.0", false);
        u.set_fetcher(|| Ok(vec![release("0.1.1")]));
        u.dialog = Some(Dialog::WhatsNew(vec![]));
        let mut events = vec![];
        u.check_now();
        wait_for_check(&mut u, &mut events);
        assert_eq!(u.dialog, Some(Dialog::ReleaseNotes));
        assert_eq!(u.manual_check(), None);
        assert!(events.is_empty(), "no toast");
        // The background check does not announce it again.
        u.offer(vec![release("0.1.1")]);
        u.poll(&mut events);
        assert!(events.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checking_now_reports_up_to_date_or_the_error() {
        let dir = temp("now-same");
        let mut u = Updates::new(egui::Context::default(), &dir, "0.2.0", false);
        u.dialog = Some(Dialog::WhatsNew(vec![]));
        u.set_fetcher(|| Ok(vec![release("0.1.1")]));
        u.check_now();
        wait_for_check(&mut u, &mut vec![]);
        assert_eq!(u.manual_check(), Some(&ManualCheck::UpToDate));
        assert!(matches!(u.dialog, Some(Dialog::WhatsNew(_))));
        u.set_fetcher(|| Err("offline".into()));
        u.check_now();
        wait_for_check(&mut u, &mut vec![]);
        assert_eq!(u.manual_check(), Some(&ManualCheck::Failed("offline".into())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_install_is_reported_with_its_version() {
        let dir = temp("fail");
        let mut u = Updates::new(egui::Context::default(), &dir, "0.1.0", false);
        u.phase = Phase::Installing("0.1.1".into());
        u.tx.send(Msg::Installed(Err("disk full".into()))).unwrap();
        u.poll(&mut vec![]);
        assert_eq!(u.phase, Phase::Failed { version: "0.1.1".into(), error: "disk full".into() });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
