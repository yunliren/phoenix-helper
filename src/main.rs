//! Phoenix Helper: a simple single-window helper for Discord Phoenix + Sunbird.
//!
//! The interface is built entirely from stock eframe/egui widgets.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod health;
mod install;
mod logging;
mod paths;
mod shortcut;
mod sunbird;
mod update;
mod version;

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, Id, RichText, Ui, Vec2};

use health::HealthReport;
use paths::Paths;
use sunbird::SunbirdStatus;

const GREEN: Color32 = Color32::from_rgb(72, 194, 106);
const RED: Color32 = Color32::from_rgb(232, 88, 88);
const ORANGE: Color32 = Color32::from_rgb(240, 172, 72);
const YELLOW: Color32 = Color32::from_rgb(232, 200, 80);
const UPDATE_INTERVAL: Duration = Duration::from_secs(30 * 60);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 780.0])
            .with_min_inner_size([460.0, 560.0])
            .with_title("Phoenix Helper"),
        ..Default::default()
    };
    eframe::run_native(
        "Phoenix Helper",
        options,
        Box::new(|cc| Ok(Box::new(PhoenixHelperApp::new(cc)))),
    )
}

// ---------------------------------------------------------------------------
// Uygulama durumu
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum RemoteInfo {
    Loading,
    Ok,
    Err(String),
}

#[derive(Clone, Debug)]
enum UpdateState {
    Loading,
    Ready(Box<update::UpdateInfo>),
    Err(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MessageKind {
    Ok,
    Warn,
    Err,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MessageAction {
    ReinstallSunbird,
    OpenSunbirdData,
}

#[derive(Clone, Debug)]
struct Message {
    kind: MessageKind,
    text: String,
    actions: Vec<MessageAction>,
}

impl Message {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            kind: MessageKind::Ok,
            text: text.into(),
            actions: Vec::new(),
        }
    }
    fn warn(text: impl Into<String>) -> Self {
        Self {
            kind: MessageKind::Warn,
            text: text.into(),
            actions: Vec::new(),
        }
    }
    fn err(text: impl Into<String>) -> Self {
        Self {
            kind: MessageKind::Err,
            text: text.into(),
            actions: Vec::new(),
        }
    }
    fn with_actions(mut self, actions: Vec<MessageAction>) -> Self {
        self.actions = actions;
        self
    }
    fn color(&self) -> Color32 {
        match self.kind {
            MessageKind::Ok => GREEN,
            MessageKind::Warn => ORANGE,
            MessageKind::Err => RED,
        }
    }
}

struct Job {
    rx: Receiver<Msg>,
}

enum Msg {
    Log(String),
    Progress(install::Progress),
    Done { ok: bool, text: String },
    QuitDone(Result<(usize, bool), String>),
}

#[derive(Clone)]
struct UiSender {
    tx: mpsc::Sender<Msg>,
    ctx: egui::Context,
}

impl UiSender {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }

    fn log(&self, text: impl Into<String>) {
        self.send(Msg::Log(text.into()));
    }
}

struct PhoenixHelperApp {
    paths: Paths,

    sunbird: SunbirdStatus,
    discord_path: Option<std::path::PathBuf>,
    discord_date: Option<String>,
    installed_version: version::InstalledVersion,
    backup_version: Option<String>,

    catalog: install::VersionCatalog,
    catalog_status: RemoteInfo,
    version_choice: install::VersionChoice,
    custom_version: String,

    update: UpdateState,
    update_rx: Option<Receiver<Result<update::UpdateInfo, String>>>,
    last_update_check: Option<Instant>,

    shortcuts: Option<shortcut::ShortcutScan>,
    shortcuts_rx: Option<Receiver<shortcut::ShortcutScan>>,
    remove_duplicate_shortcuts: bool,

    health: HealthReport,

    job: Option<Job>,
    progress_visible: bool,
    progress_shown: f32,
    progress_target: f32,
    phase: String,

    log: Vec<String>,
    message: Option<Message>,
    launch_check_rx: Option<Receiver<install::LaunchOutcome>>,

    discord_running: bool,
    show_discord_warning: bool,
    last_process_check: Instant,
    quit_requested_at: Option<Instant>,
    force_close_ready: bool,

    started: Instant,
}

impl PhoenixHelperApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 6.0);
        });

        let paths = Paths::detect();
        let mut app = Self {
            paths,
            sunbird: SunbirdStatus::default(),
            discord_path: None,
            discord_date: None,
            installed_version: version::InstalledVersion::default(),
            backup_version: None,
            catalog: install::VersionCatalog::default(),
            catalog_status: RemoteInfo::Loading,
            version_choice: install::VersionChoice::default(),
            custom_version: String::new(),
            update: UpdateState::Loading,
            update_rx: None,
            last_update_check: None,
            shortcuts: None,
            shortcuts_rx: None,
            remove_duplicate_shortcuts: false,
            health: HealthReport::default(),
            job: None,
            progress_visible: false,
            progress_shown: 0.0,
            progress_target: 0.0,
            phase: String::new(),
            log: Vec::new(),
            message: None,
            launch_check_rx: None,
            discord_running: false,
            show_discord_warning: false,
            last_process_check: Instant::now(),
            quit_requested_at: None,
            force_close_ready: false,
            started: Instant::now(),
        };

        app.refresh_local();
        app.rescan_health();
        app.discord_running = install::discord_running(&app.paths);
        app.push_log(format!(
            "Phoenix Helper started ({} / {}).",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        app.push_log(format!(
            "Install folder: {}",
            app.paths.install_root.display()
        ));
        app.start_update_check(&cc.egui_ctx);
        app
    }

    fn refresh_local(&mut self) {
        self.sunbird = sunbird::detect(&self.paths);
        self.discord_path = self.paths.discord_install_path();
        self.discord_date = paths::format_mtime(&self.paths.app_dir());
        self.installed_version = version::detect(&self.paths);
        self.backup_version = self.paths.newest_backup_version().map(|(v, _)| v);
    }

    fn recommended_version(&self) -> Option<String> {
        self.catalog
            .recommended
            .as_ref()
            .map(|build| build.version.clone())
    }

    fn rescan_health(&mut self) {
        let recommended = self.recommended_version();
        self.health = health::scan(&self.paths, recommended.as_deref());
    }

    fn push_log(&mut self, text: impl Into<String>) {
        let text = text.into();
        logging::log(&self.paths, &text);
        let secs = self.started.elapsed().as_secs();
        self.log
            .push(format!("[{:02}:{:02}] {text}", secs / 60, secs % 60));
        if self.log.len() > 500 {
            self.log.drain(0..100);
        }
    }

    fn show_message(&mut self, message: Message) {
        self.push_log(message.text.clone());
        self.message = Some(message);
    }

    fn fade(&self, index: usize) -> f32 {
        let t = self.started.elapsed().as_secs_f32() - index as f32 * 0.1;
        let t = (t / 0.35).clamp(0.0, 1.0);
        egui::emath::easing::cubic_out(t)
    }

    // -----------------------------------------------------------------------
    // Background jobs
    // -----------------------------------------------------------------------

    fn start_update_check(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_some() {
            return;
        }
        self.last_update_check = Some(Instant::now());
        self.update = UpdateState::Loading;
        if self.catalog.latest.is_none() && self.catalog.recommended.is_none() {
            self.catalog_status = RemoteInfo::Loading;
        }
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let paths = self.paths.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = update::check(&paths).map_err(|err| format!("{err:#}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn maybe_start_update_check(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_some() {
            return;
        }
        let due = self
            .last_update_check
            .is_none_or(|last| last.elapsed() >= UPDATE_INTERVAL);
        if due {
            self.start_update_check(ctx);
        }
    }

    fn begin_install(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            self.message = Some(Message::warn(
                "Another operation is still running. Wait for it to finish.",
            ));
            return;
        }
        if self
            .version_choice
            .selected_version(&self.catalog, &self.custom_version)
            .is_none()
        {
            let text = if self.version_choice == install::VersionChoice::Custom
                && !self.custom_version.trim().is_empty()
                && !install::is_valid_version(&self.custom_version)
            {
                "Enter a version like 2.0.101321."
            } else if matches!(self.catalog_status, RemoteInfo::Loading) {
                "Version list is still loading. Try again in a moment."
            } else {
                "Choose a version first."
            };
            self.show_message(Message::err(text));
            return;
        }
        self.discord_running = install::discord_running(&self.paths);
        if self.discord_running {
            self.show_discord_warning = true;
            self.last_process_check = Instant::now();
            self.push_log("Discord is running - close it to install the update.");
            return;
        }
        self.show_discord_warning = false;
        self.message = None;
        self.progress_visible = true;
        self.progress_shown = 0.0;
        self.progress_target = 0.0;
        self.phase = "Preparing…".into();

        let (tx, rx) = mpsc::channel();
        self.job = Some(Job { rx });
        let sender = UiSender {
            tx,
            ctx: ctx.clone(),
        };
        let paths = self.paths.clone();
        let choice = self.version_choice.clone();
        let custom = self.custom_version.clone();
        let catalog = self.catalog.clone();
        std::thread::spawn(
            move || match run_install(&paths, choice, custom, catalog, &sender) {
                Ok(text) => sender.send(Msg::Done { ok: true, text }),
                Err(err) => sender.send(Msg::Done {
                    ok: false,
                    text: format!("Install failed: {err:#}"),
                }),
            },
        );
    }

    fn begin_sunbird_install(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            self.show_message(Message::warn(
                "Another operation is still running. Wait for it to finish.",
            ));
            return;
        }
        self.message = None;
        self.progress_visible = true;
        self.progress_shown = 0.0;
        self.progress_target = 0.0;
        self.phase = "Preparing Sunbird…".into();

        let (tx, rx) = mpsc::channel();
        self.job = Some(Job { rx });
        let sender = UiSender {
            tx,
            ctx: ctx.clone(),
        };
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let mut progress = {
                let sender = sender.clone();
                move |p: install::Progress| sender.send(Msg::Progress(p))
            };
            let result = sunbird::install(&paths, &mut progress);
            drop(progress);
            match result {
                Ok(text) => sender.send(Msg::Done { ok: true, text }),
                Err(err) => sender.send(Msg::Done {
                    ok: false,
                    text: format!("Could not install Sunbird: {err:#}"),
                }),
            }
        });
    }

    fn begin_quit_discord(&mut self, ctx: &egui::Context, force: bool) {
        if self.job.is_some() {
            self.show_message(Message::warn(
                "Another operation is still running. Wait for it to finish.",
            ));
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.job = Some(Job { rx });
        let sender = UiSender {
            tx,
            ctx: ctx.clone(),
        };
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let result = if force {
                install::force_close_discord(&paths)
            } else {
                install::ask_discord_to_quit(&paths)
            }
            .map(|count| (count, force))
            .map_err(|err| format!("{err:#}"));
            sender.send(Msg::QuitDone(result));
        });
    }

    fn retry_install(&mut self, ctx: &egui::Context) {
        self.discord_running = install::discord_running(&self.paths);
        if self.discord_running {
            self.show_discord_warning = true;
            self.show_message(Message::warn("Discord is still running."));
        } else {
            self.show_discord_warning = false;
            self.quit_requested_at = None;
            self.force_close_ready = false;
            self.begin_install(ctx);
        }
    }

    /// Re-checks Phoenix processes once per second while a warning is visible.
    fn tick_process_state(&mut self, ctx: &egui::Context) {
        let watching = self.show_discord_warning || self.quit_requested_at.is_some();
        if !watching {
            return;
        }
        if self.last_process_check.elapsed() >= Duration::from_secs(1) {
            self.last_process_check = Instant::now();
            self.discord_running = install::discord_running(&self.paths);
            if !self.discord_running {
                if self.show_discord_warning {
                    self.show_message(Message::ok("Discord is closed."));
                }
                self.show_discord_warning = false;
                self.quit_requested_at = None;
                self.force_close_ready = false;
            } else if self
                .quit_requested_at
                .is_some_and(|started| started.elapsed() >= Duration::from_secs(10))
            {
                self.force_close_ready = true;
            }
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn start_shortcut_scan(&mut self, ctx: &egui::Context) {
        if self.shortcuts_rx.is_some() {
            return;
        }
        let paths = self.paths.clone();
        let (tx, rx) = mpsc::channel();
        self.shortcuts_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let scan = shortcut::scan(&paths);
            let _ = tx.send(scan);
            ctx.request_repaint();
        });
    }

    fn fix_shortcuts(&mut self, ctx: &egui::Context) {
        let Some(scan) = self.shortcuts.clone() else {
            return;
        };
        let report = shortcut::fix(&self.paths, self.remove_duplicate_shortcuts, &scan);
        for action in &report.actions {
            self.push_log(action.clone());
        }
        for error in &report.errors {
            self.push_log(format!("Shortcut error: {error}"));
        }
        let mut lines = report.actions.clone();
        lines.extend(report.errors.iter().map(|error| format!("Error: {error}")));
        if lines.is_empty() {
            lines.push("No shortcut changes were needed.".into());
        }
        self.message = Some(if report.errors.is_empty() {
            Message::ok(lines.join("\n"))
        } else {
            Message::warn(lines.join("\n"))
        });
        self.shortcuts = None;
        self.start_shortcut_scan(ctx);
    }

    fn shortcuts_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(4.0);
        let mut fix = false;
        let mut rescan = false;

        egui::CollapsingHeader::new("Shortcuts")
            .default_open(false)
            .show(ui, |ui| {
                if self.shortcuts.is_none() && self.shortcuts_rx.is_none() {
                    self.start_shortcut_scan(ctx);
                }
                if self.shortcuts_rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label("Scanning shortcuts…");
                    });
                }

                let Some(scan) = self.shortcuts.clone() else {
                    return;
                };

                match (&scan.canonical_path, &scan.canonical_target) {
                    (Some(path), Some(target)) => {
                        ui.label(
                            RichText::new(format!(
                                "Canonical: {} → {}",
                                path.display(),
                                target.display()
                            ))
                            .small(),
                        );
                    }
                    _ => {
                        ui.label(
                            RichText::new(
                                "Canonical shortcut needs Discord Phoenix or Sunbird.",
                            )
                            .small(),
                        );
                    }
                }

                ui.horizontal(|ui| {
                    if ui.button("Fix shortcuts").clicked() {
                        fix = true;
                    }
                    if ui.small_button("Refresh").clicked() {
                        rescan = true;
                    }
                });
                ui.checkbox(
                    &mut self.remove_duplicate_shortcuts,
                    "also remove duplicate Discord shortcuts",
                );
                ui.label(
                    RichText::new(
                        "Off by default. Only exact-name duplicates that point nowhere useful are removed; Discord's own shortcuts are never touched.",
                    )
                    .small()
                    .color(ui.visuals().weak_text_color()),
                );

                if scan.entries.is_empty() {
                    ui.label("No Discord/Phoenix/Sunbird shortcuts found.");
                } else if scan.entries.len() > 5 {
                    egui::CollapsingHeader::new(format!(
                        "Shortcut list ({} entries)",
                        scan.entries.len()
                    ))
                    .default_open(false)
                    .show(ui, |ui| render_shortcut_list(ui, &scan.entries));
                } else {
                    render_shortcut_list(ui, &scan.entries);
                }

                for error in &scan.errors {
                    ui.label(RichText::new(error).small().color(RED));
                }
            });

        if rescan {
            self.shortcuts = None;
            self.start_shortcut_scan(ctx);
        }
        if fix {
            self.fix_shortcuts(ctx);
        }
    }

    fn launch_sunbird(&mut self, ctx: &egui::Context) {
        let wrong_target = self
            .sunbird
            .target
            .as_ref()
            .filter(|target| {
                !self
                    .paths
                    .phoenix_roots()
                    .iter()
                    .any(|root| crate::paths::path_is_within(target, root))
            })
            .cloned();
        if let Some(target) = wrong_target {
            let text = format!(
                "Sunbird is set to start Discord from {} instead of Discord Phoenix. Sunbird is pointing at the wrong Discord.",
                target.display()
            );
            self.message = Some(Message::err(text.clone()).with_actions(vec![
                MessageAction::ReinstallSunbird,
                MessageAction::OpenSunbirdData,
            ]));
            self.push_log(text);
            return;
        }
        match sunbird::launch(&self.paths) {
            Ok(()) => {
                self.message = Some(Message::ok("Opening Sunbird."));
                self.push_log("Sunbird launched.");
                let paths = self.paths.clone();
                let (tx, rx) = mpsc::channel();
                self.launch_check_rx = Some(rx);
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let baseline: std::collections::HashSet<u32> =
                        install::discord_processes(&paths)
                            .into_iter()
                            .map(|process| process.pid)
                            .collect();
                    let mut outcome = install::LaunchOutcome::Nothing;
                    for _ in 0..10 {
                        std::thread::sleep(Duration::from_secs(1));
                        let started: Vec<_> = install::discord_processes(&paths)
                            .into_iter()
                            .filter(|process| !baseline.contains(&process.pid))
                            .collect();
                        if !started.is_empty() {
                            outcome = install::classify_launch(started);
                            break;
                        }
                    }
                    let _ = tx.send(outcome);
                    ctx.request_repaint();
                });
            }
            Err(err) => {
                self.message = Some(Message::err(format!("Could not open Sunbird: {err:#}")));
                self.push_log(format!("Could not open Sunbird: {err:#}"));
            }
        }
    }

    fn poll_background(&mut self, _ctx: &egui::Context) {
        // Update check (also refreshes the version catalog)
        if let Some(rx) = self.update_rx.take() {
            match rx.try_recv() {
                Ok(Ok(info)) => {
                    for notice in &info.catalog.notices {
                        self.push_log(format!("Version info warning: {notice}"));
                    }
                    if let Some(latest) = &info.latest {
                        self.push_log(format!("Latest stable: {latest}"));
                    }
                    if let Some(recommended) = &info.recommended {
                        self.push_log(format!("Sunbird recommendation: {recommended}"));
                    }
                    match &info.installed {
                        Some(installed) => self.push_log(format!(
                            "Installed Phoenix: {installed} ({})",
                            info.installed_source
                        )),
                        None => self.push_log("Installed Phoenix version could not be detected."),
                    }
                    self.catalog = info.catalog.clone();
                    self.catalog_status = RemoteInfo::Ok;
                    self.refresh_local();
                    self.rescan_health();
                    self.update = UpdateState::Ready(Box::new(info));
                }
                Ok(Err(err)) => {
                    self.push_log(format!("Could not check for updates: {err}"));
                    if self.catalog.latest.is_none() && self.catalog.recommended.is_none() {
                        self.catalog_status = RemoteInfo::Err(err.clone());
                    }
                    self.update = UpdateState::Err(err);
                }
                Err(TryRecvError::Empty) => self.update_rx = Some(rx),
                Err(TryRecvError::Disconnected) => {
                    let err = "Could not connect.".to_string();
                    if self.catalog.latest.is_none() && self.catalog.recommended.is_none() {
                        self.catalog_status = RemoteInfo::Err(err.clone());
                    }
                    self.update = UpdateState::Err(err);
                }
            }
        }

        // Shortcut scan (background, started when the section is opened)
        if let Some(rx) = self.shortcuts_rx.take() {
            match rx.try_recv() {
                Ok(scan) => self.shortcuts = Some(scan),
                Err(TryRecvError::Empty) => self.shortcuts_rx = Some(rx),
                Err(TryRecvError::Disconnected) => {}
            }
        }

        // Post-launch check: did Discord actually appear, and which one?
        if let Some(rx) = self.launch_check_rx.take() {
            match rx.try_recv() {
                Ok(install::LaunchOutcome::Phoenix(processes)) => {
                    let pid = processes.first().map(|process| process.pid).unwrap_or(0);
                    let text = format!("Discord Phoenix started (pid {pid})");
                    self.message = Some(Message::ok(text.clone()));
                    self.push_log(text);
                    self.discord_running = true;
                }
                Ok(install::LaunchOutcome::Other(processes)) => {
                    let exe = processes
                        .first()
                        .map(|process| process.exe.display().to_string())
                        .unwrap_or_else(|| "an unknown path".into());
                    let text = format!(
                        "Sunbird started Discord from {exe} instead of Discord Phoenix. Sunbird is pointing at the wrong Discord."
                    );
                    self.message = Some(Message::err(text.clone()).with_actions(vec![
                        MessageAction::ReinstallSunbird,
                        MessageAction::OpenSunbirdData,
                    ]));
                    self.push_log(text);
                    for process in &processes {
                        self.push_log(format!(
                            "Discord process: {} (pid {}) {}",
                            process.name,
                            process.pid,
                            process.exe.display()
                        ));
                    }
                    self.discord_running = install::discord_running(&self.paths);
                }
                Ok(install::LaunchOutcome::Nothing) => {
                    let text = "Sunbird started but Discord did not open. Is Discord Phoenix installed? Try closing all Discord processes first.";
                    self.message = Some(Message::err(text));
                    self.push_log(text);
                }
                Err(TryRecvError::Empty) => self.launch_check_rx = Some(rx),
                Err(TryRecvError::Disconnected) => {}
            }
        }

        // Main job (install / Sunbird / closing Discord)
        let Some(job) = self.job.take() else {
            return;
        };
        let mut finished = false;
        let mut saw_terminal = false;
        loop {
            match job.rx.try_recv() {
                Ok(msg) => {
                    let is_terminal = matches!(msg, Msg::Done { .. } | Msg::QuitDone(_));
                    self.handle_msg(msg);
                    if is_terminal {
                        saw_terminal = true;
                        finished = true;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if !finished {
            self.job = Some(job);
        } else if !saw_terminal {
            self.message = Some(Message::err(
                "The job stopped unexpectedly. Check the log for details.",
            ));
            self.push_log("The job stopped unexpectedly (channel closed).");
        }
    }

    fn handle_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Log(text) => self.push_log(text),
            Msg::Progress(progress) => {
                self.progress_visible = true;
                self.progress_target = progress.fraction.clamp(0.0, 1.0);
                self.phase = progress.text;
            }
            Msg::Done { ok, text } => {
                self.progress_visible = true;
                if ok {
                    self.progress_target = 1.0;
                    self.phase = "Completed".into();
                    self.message = Some(Message::ok(text.clone()));
                    self.show_discord_warning = false;
                    self.quit_requested_at = None;
                    self.force_close_ready = false;
                    self.shortcuts = None;
                } else {
                    self.progress_target = self.progress_target.min(0.99);
                    self.phase = "Error".into();
                    self.message = Some(Message::err(text.clone()));
                    if text.contains("Discord is running") {
                        self.discord_running = true;
                        self.show_discord_warning = true;
                    }
                }
                self.push_log(text);
                self.refresh_local();
                if ok {
                    let installed = self.installed_version.version.clone();
                    let source = self.installed_version.source.label().to_string();
                    if let UpdateState::Ready(info) = &mut self.update {
                        info.installed = installed;
                        info.installed_source = source;
                    }
                }
                self.rescan_health();
                self.discord_running = install::discord_running(&self.paths);
            }
            Msg::QuitDone(result) => match result {
                Ok((count, force)) => {
                    if count == 0 {
                        self.message = Some(Message::ok("Discord is not running."));
                        self.push_log("Discord is not running.");
                        self.discord_running = false;
                        self.show_discord_warning = false;
                        self.quit_requested_at = None;
                        self.force_close_ready = false;
                    } else if force {
                        self.message = Some(Message::warn(format!(
                            "Force-closed {count} Discord process(es)."
                        )));
                        self.push_log(format!("Force-closed {count} Discord process(es)."));
                        self.discord_running = install::discord_running(&self.paths);
                    } else {
                        self.message = Some(Message::warn(format!(
                            "Asked {count} Discord process(es) to close. Waiting up to 10 seconds…"
                        )));
                        self.push_log(format!("Asked {count} Discord process(es) to close."));
                        self.quit_requested_at = Some(Instant::now());
                        self.force_close_ready = false;
                        self.discord_running = true;
                    }
                }
                Err(err) => {
                    self.message = Some(Message::err(format!("Could not close Discord: {err}")));
                    self.push_log(format!("Could not close Discord: {err}"));
                }
            },
        }
    }

    fn tick_animations(&mut self, ctx: &egui::Context) {
        self.progress_shown =
            ctx.animate_value_with_time(Id::unique("progress-value"), self.progress_target, 0.3);
        if self.started.elapsed().as_secs_f32() < 1.6 {
            ctx.request_repaint();
        }
        if self.job.is_some()
            || self.update_rx.is_some()
            || self.launch_check_rx.is_some()
            || self.shortcuts_rx.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        if let Some(last) = self.last_update_check {
            let remaining = UPDATE_INTERVAL.saturating_sub(last.elapsed());
            ctx.request_repaint_after(remaining.max(Duration::from_secs(1)));
        }
    }

    // -----------------------------------------------------------------------
    // UI sections
    // -----------------------------------------------------------------------

    fn header(&self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Phoenix Helper").size(30.0).strong());
            ui.label(
                RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
        });
        ui.label(
            RichText::new("A simple helper for Discord Phoenix + Sunbird")
                .color(ui.visuals().weak_text_color()),
        );
        ui.add_space(6.0);
    }

    fn update_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(12)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Updates").strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(self.update_rx.is_none(), egui::Button::new("Check now"))
                            .clicked()
                        {
                            self.start_update_check(ctx);
                        }
                    });
                });

                let state = self.update.clone();
                match state {
                    UpdateState::Loading => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0));
                            ui.label("Checking for updates…");
                        });
                    }
                    UpdateState::Err(err) => {
                        ui.label(
                            RichText::new("Could not check for updates (offline?)").color(RED),
                        );
                        ui.label(
                            RichText::new(err.as_str())
                                .small()
                                .color(ui.visuals().weak_text_color()),
                        );
                    }
                    UpdateState::Ready(info) => {
                        match update::phoenix_update(
                            info.installed.as_deref(),
                            info.latest.as_deref(),
                        ) {
                            update::PhoenixUpdate::UpToDate { latest } => {
                                ui.label(
                                    RichText::new(format!(
                                        "Discord Phoenix is up to date ({latest})"
                                    ))
                                    .strong()
                                    .color(GREEN),
                                );
                            }
                            update::PhoenixUpdate::Available { latest, installed } => {
                                ui.label(
                                    RichText::new(format!(
                                        "Update available: {latest} (you have {installed})"
                                    ))
                                    .strong()
                                    .color(YELLOW),
                                );
                                if ui
                                    .add_enabled(
                                        self.job.is_none(),
                                        egui::Button::new("Update now"),
                                    )
                                    .clicked()
                                {
                                    self.update_now(&latest, ctx);
                                }
                            }
                            update::PhoenixUpdate::Unknown => {
                                ui.label(
                                    RichText::new("Installed Phoenix version unknown")
                                        .color(ORANGE),
                                );
                                if let Some(latest) = &info.latest {
                                    ui.label(
                                        RichText::new(format!("Newest available: {latest}"))
                                            .small(),
                                    );
                                }
                            }
                        }

                        if update::needs_sunbird_warning(
                            info.latest.as_deref(),
                            info.recommended.as_deref(),
                        ) {
                            ui.label(
                                RichText::new("Sunbird may not support the newest build yet")
                                    .small()
                                    .color(YELLOW),
                            );
                        }

                        let mut detail = Vec::new();
                        match &info.installed {
                            Some(installed) => detail
                                .push(format!("Installed {installed} ({})", info.installed_source)),
                            None => detail.push("Installed version unknown".to_string()),
                        }
                        if let Some(recommended) = &info.recommended {
                            detail.push(format!("Sunbird recommends {recommended}"));
                        }
                        ui.label(
                            RichText::new(detail.join(" · "))
                                .small()
                                .color(ui.visuals().weak_text_color()),
                        );
                    }
                }
            });
        ui.add_space(8.0);
    }

    fn update_now(&mut self, latest: &str, ctx: &egui::Context) {
        self.version_choice = if self
            .catalog
            .latest
            .as_ref()
            .is_some_and(|build| build.version == latest)
        {
            install::VersionChoice::Newest
        } else {
            install::VersionChoice::Known(latest.to_string())
        };
        self.begin_install(ctx);
    }

    fn status_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(12)
            .inner_margin(12)
            .show(ui, |ui| {
                // 1) Sunbird
                let installed = self.sunbird.installed;
                let (kind, title, detail) = if installed {
                    let detail = match (&self.sunbird.version, &self.sunbird.location) {
                        (Some(version), Some(location)) => {
                            format!("Version {version} · {}", location.display())
                        }
                        (Some(version), None) => {
                            format!("Version {version} · {}", self.paths.sunbird_exe.display())
                        }
                        (None, Some(location)) => {
                            format!("Version unknown · {}", location.display())
                        }
                        (None, None) => {
                            format!("Version unknown · {}", self.paths.sunbird_exe.display())
                        }
                    };
                    let detail = match &self.sunbird.target {
                        Some(target) => format!("{detail} · target: {}", target.display()),
                        None => detail,
                    };
                    (StatusKind::Ok, "Sunbird is installed", detail)
                } else {
                    (
                        StatusKind::Err,
                        "Sunbird is not installed",
                        "Plugins cannot work without Sunbird.".to_string(),
                    )
                };
                let action = if installed {
                    None
                } else {
                    Some("Install Sunbird")
                };
                if status_row(ui, self.fade(0), kind, title, &detail, action) {
                    self.begin_sunbird_install(ctx);
                }
                ui.separator();

                // 2) Discord Phoenix
                let installed = self.discord_path.is_some();
                let (kind, title, detail) = if installed {
                    let version = match (&self.installed_version.version, &self.backup_version) {
                        (Some(v), _) => format!(
                            "Version {v} ({})",
                            self.installed_version.source.label()
                        ),
                        (None, Some(backup)) => {
                            format!("Version unknown (last backup: {backup})")
                        }
                        (None, None) => "Version unknown".to_string(),
                    };
                    (
                        StatusKind::Ok,
                        "Discord Phoenix is installed",
                        format!(
                            "{version} · {} · Last modified: {}",
                            self.paths.app_dir().display(),
                            self.discord_date.as_deref().unwrap_or("unknown")
                        ),
                    )
                } else {
                    (
                        StatusKind::Err,
                        "Discord Phoenix is not installed",
                        "Use the big button below to install it.".to_string(),
                    )
                };
                status_row(ui, self.fade(1), kind, title, &detail, None);
                ui.separator();

                // 3) Version info / Sunbird recommendation
                let alpha = self.fade(2);
                match &self.catalog_status {
                    RemoteInfo::Loading => {
                        ui.scope(|ui| {
                            ui.set_opacity(alpha);
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(18.0));
                                ui.vertical(|ui| {
                                    ui.label(RichText::new("Checking version info…").strong());
                                    ui.label(
                                        RichText::new("Waiting for the internet connection.")
                                            .small()
                                            .color(ui.visuals().weak_text_color()),
                                    );
                                });
                            });
                        });
                    }
                    RemoteInfo::Ok => match &self.catalog.recommended {
                        Some(build) => {
                            status_row(
                                ui,
                                alpha,
                                StatusKind::Ok,
                                "Sunbird recommendation ready",
                                &format!("Sunbird's tested version: {}", build.version),
                                None,
                            );
                        }
                        None => {
                            status_row(
                                ui,
                                alpha,
                                StatusKind::Warn,
                                "No Sunbird recommendation",
                                "Pick a version manually below.",
                                None,
                            );
                        }
                    },
                    RemoteInfo::Err(err) => {
                        status_row(
                            ui,
                            alpha,
                            StatusKind::Err,
                            "Could not fetch version info",
                            err,
                            None,
                        );
                    }
                }
                if self.sunbird.installed && self.discord_path.is_none() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Sunbird is installed but Discord Phoenix is not - install Discord Phoenix first.",
                        )
                        .small()
                        .color(ORANGE),
                    );
                }
            });
    }

    fn actions_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(12)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.label(RichText::new("Version to install").strong());

                let newest_label = match &self.catalog.latest {
                    Some(build) => format!("Newest ({})", build.version),
                    None => "Newest".to_string(),
                };
                let recommended_label = match &self.catalog.recommended {
                    Some(build) => format!("Sunbird recommended ({})", build.version),
                    None => "Sunbird recommended".to_string(),
                };
                ui.radio_value(
                    &mut self.version_choice,
                    install::VersionChoice::Newest,
                    newest_label,
                );
                ui.radio_value(
                    &mut self.version_choice,
                    install::VersionChoice::Recommended,
                    recommended_label,
                );
                for other in &self.catalog.others {
                    ui.radio_value(
                        &mut self.version_choice,
                        install::VersionChoice::Known(other.version.clone()),
                        format!("{} ({})", other.version, other.source.label()),
                    );
                }
                ui.radio_value(
                    &mut self.version_choice,
                    install::VersionChoice::Custom,
                    "Custom…",
                );

                if self.version_choice == install::VersionChoice::Custom {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.custom_version)
                            .hint_text("2.0.101321")
                            .desired_width(180.0),
                    );
                    if !self.custom_version.trim().is_empty()
                        && !install::is_valid_version(&self.custom_version)
                    {
                        ui.label(
                            RichText::new("Enter a version like 2.0.101321")
                                .small()
                                .color(RED),
                        );
                    }
                }

                let selected = self
                    .version_choice
                    .selected_version(&self.catalog, &self.custom_version);
                let sha_known = selected
                    .as_deref()
                    .and_then(|version| self.catalog.lookup(version))
                    .and_then(|build| build.sha256.as_ref())
                    .is_some();
                if let Some(version) = &selected {
                    if !sha_known {
                        ui.label(
                            RichText::new(
                                "SHA-256 unknown for this version - the download can't be verified",
                            )
                            .small()
                            .color(ORANGE),
                        );
                    }
                    if let Some(recommended) = self.recommended_version()
                        && version::is_newer(version, &recommended)
                    {
                        ui.label(
                            RichText::new(
                                "Sunbird may not support this build yet. If Discord crashes, choose the Sunbird recommended version.",
                            )
                            .small()
                            .color(YELLOW),
                        );
                    }
                }

                ui.add_space(4.0);
                let accent = ui.visuals().selection.bg_fill;
                let button_text = match &selected {
                    Some(version) => format!("Download and install {version}"),
                    None => "Download and install Phoenix".to_string(),
                };
                let button = egui::Button::new(
                    RichText::new(button_text)
                        .size(17.0)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(accent)
                .min_size(Vec2::new(ui.available_width(), 46.0));
                let enabled = self.job.is_none();
                if ui.add_enabled(enabled, button).clicked() {
                    self.begin_install(ctx);
                }
            });

        ui.add_space(8.0);
        let sunbird_ok = self.sunbird.installed;
        let discord_ok = self.discord_path.is_some();
        let can_open = sunbird_ok && discord_ok;
        ui.horizontal(|ui| {
            let full = ui.available_width();
            let open_width = if sunbird_ok { full } else { (full - 8.0) / 2.0 };
            let open = ui.add_enabled(
                can_open,
                egui::Button::new("Open with Sunbird").min_size(Vec2::new(open_width, 38.0)),
            );
            let open = if sunbird_ok {
                open.on_disabled_hover_text("Install Discord Phoenix first")
            } else {
                open.on_disabled_hover_text("Install Sunbird first")
            };
            if open.clicked() {
                self.launch_sunbird(ctx);
            }
            if !sunbird_ok {
                let remaining = ui.available_width();
                if ui
                    .add(egui::Button::new("Install Sunbird").min_size(Vec2::new(remaining, 38.0)))
                    .clicked()
                {
                    self.begin_sunbird_install(ctx);
                }
            }
        });
    }

    fn discord_warning(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        if !self.show_discord_warning {
            return;
        }
        ui.add_space(8.0);
        let alpha = ctx.animate_bool_with_time(Id::unique("discord-warning"), true, 0.25);
        egui::Frame::new()
            .fill(ORANGE.gamma_multiply(0.14 * alpha))
            .stroke(egui::Stroke::new(1.0, ORANGE.gamma_multiply(0.7 * alpha)))
            .corner_radius(10)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Discord is running - close it to install the update")
                        .strong()
                        .color(ORANGE),
                );
                ui.label("Phoenix must be closed before the install can replace its files.");
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.job.is_none(), egui::Button::new("Close Discord"))
                        .clicked()
                    {
                        self.begin_quit_discord(ctx, false);
                    }
                    if ui.button("Try again").clicked() {
                        self.retry_install(ctx);
                    }
                });
                if self.force_close_ready {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Discord is still running after 10 seconds.").color(ORANGE),
                    );
                    if ui
                        .add_enabled(self.job.is_none(), egui::Button::new("Force close"))
                        .clicked()
                    {
                        self.begin_quit_discord(ctx, true);
                    }
                } else if self.quit_requested_at.is_some() {
                    ui.label(
                        RichText::new("Waiting for Discord to close…")
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                }
            });
    }

    fn progress_section(&mut self, ui: &mut Ui) {
        if !self.progress_visible {
            return;
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if self.job.is_some() {
                ui.add(egui::Spinner::new().size(16.0));
            }
            ui.label(RichText::new(self.phase.as_str()).strong());
        });
        ui.add(
            egui::ProgressBar::new(self.progress_shown)
                .animate(true)
                .show_percentage(),
        );
    }

    fn message_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(message) = self.message.clone() else {
            return;
        };
        ui.add_space(8.0);
        let alpha = ctx.animate_bool_with_time(Id::unique("message-banner"), true, 0.25);
        let color = message.color();
        egui::Frame::new()
            .fill(color.gamma_multiply(0.14 * alpha))
            .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.55 * alpha)))
            .corner_radius(10)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(message.text.as_str()).color(color));
                    if ui.small_button("✖").on_hover_text("Dismiss").clicked() {
                        self.message = None;
                    }
                });
                if !message.actions.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for action in &message.actions {
                            match action {
                                MessageAction::ReinstallSunbird => {
                                    if ui.button("Reinstall Sunbird").clicked() {
                                        self.begin_sunbird_install(ctx);
                                    }
                                }
                                MessageAction::OpenSunbirdData => {
                                    if ui.button("Open folder of Sunbird data").clicked() {
                                        match logging::open_path(&self.paths.sunbird_data_dir) {
                                            Ok(()) => self.push_log(format!(
                                                "Opened: {}",
                                                self.paths.sunbird_data_dir.display()
                                            )),
                                            Err(err) => {
                                                self.show_message(Message::err(format!(
                                                    "Could not open the folder: {err:#}"
                                                )));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    });
                }
            });
    }

    fn health_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(10.0);
        let mut refresh = false;
        let mut reset = false;
        let mut install_recommended = false;
        let mut reinstall_sunbird = false;

        egui::CollapsingHeader::new(RichText::new("Problem check").strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.small_button("Refresh").clicked() {
                        refresh = true;
                    }
                    ui.label(
                        RichText::new("Checks your install and repairs it with one click.")
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                });

                let health = self.health.clone();
                let mut issues = 0usize;

                if let Some(crashes) = health.safe_mode_crashes.filter(|n| *n >= 2) {
                    issues += 1;
                    ui.label(
                        RichText::new(format!(
                            "Sunbird is in safe mode: {crashes} crashes in a row, plugins are off."
                        ))
                        .color(ORANGE),
                    );
                    if ui.button("Reset").clicked() {
                        reset = true;
                    }
                }

                if health.version_newer_than_recommended {
                    issues += 1;
                    ui.label(
                        RichText::new(format!(
                            "Installed version ({}) is newer than Sunbird's recommended version ({}). Plugins may crash.",
                            health.installed_version.as_deref().unwrap_or("?"),
                            health.recommended_version.as_deref().unwrap_or("?")
                        ))
                        .color(ORANGE),
                    );
                    if ui.button("Install recommended version").clicked() {
                        install_recommended = true;
                    }
                }

                if let Some(target) = &health.sunbird_target
                    && !health.sunbird_target_ok
                {
                    issues += 1;
                    ui.label(
                        RichText::new(format!(
                            "Sunbird is set to start a different Discord: {}",
                            target.display()
                        ))
                        .color(ORANGE),
                    );
                    ui.label(
                        RichText::new(
                            "Close all Discord apps first; the Sunbird installer will ask which Discord to start.",
                        )
                        .small()
                        .color(ui.visuals().weak_text_color()),
                    );
                    if ui.button("Reinstall Sunbird").clicked() {
                        reinstall_sunbird = true;
                    }
                }

                if health.discord_installs.len() > 1 {
                    issues += 1;
                    ui.label(RichText::new("Multiple Discord installs found:").color(ORANGE));
                    for install in &health.discord_installs {
                        let version = install.version.as_deref().unwrap_or("version unknown");
                        let mut tags = Vec::new();
                        if install.is_phoenix {
                            tags.push("Phoenix");
                        }
                        if install.sunbird_targets {
                            tags.push("Sunbird targets this");
                        }
                        let suffix = if tags.is_empty() {
                            String::new()
                        } else {
                            format!(" [{}]", tags.join(", "))
                        };
                        let location = install.exe.as_deref().unwrap_or(&install.path);
                        ui.monospace(format!("{version} · {}{}", location.display(), suffix));
                    }
                    if let Some(target) = &health.sunbird_target {
                        ui.label(format!("Sunbird currently targets: {}", target.display()));
                    }
                }

                if health.plugins_disabled {
                    issues += 1;
                    ui.label(format!(
                        "Plugins appear to be disabled, you can enable them in Settings > Sunbird ({} plugin files found).",
                        health.plugin_files
                    ));
                }

                if issues == 0 {
                    ui.label(RichText::new("No problems found.").color(GREEN));
                }

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("If Sunbird misbehaves:")
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                    if ui.small_button("Reinstall Sunbird").clicked() {
                        reinstall_sunbird = true;
                    }
                });
                self.shortcuts_section(ui, ctx);
            });

        if refresh {
            self.rescan_health();
            self.push_log("Problem check refreshed.");
        }
        if reset {
            match health::reset_safe_mode(&self.paths) {
                Ok(()) => {
                    self.message = Some(Message::ok("Safe-mode counter reset."));
                    self.push_log("unclean-starts reset.");
                }
                Err(err) => {
                    self.message = Some(Message::err(format!("{err:#}")));
                    self.push_log(format!("Reset failed: {err:#}"));
                }
            }
            self.rescan_health();
        }
        if install_recommended {
            self.version_choice = install::VersionChoice::Recommended;
            self.begin_install(ctx);
        }
        if reinstall_sunbird {
            self.begin_sunbird_install(ctx);
        }
    }

    fn log_section(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        egui::CollapsingHeader::new("Details (log)")
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.link("Open log file").clicked() {
                        let path = logging::log_path(&self.paths);
                        match logging::open_path(&path) {
                            Ok(()) => self.push_log(format!("Opened log file: {}", path.display())),
                            Err(err) => {
                                self.message = Some(Message::err(format!(
                                    "Could not open the log file: {err:#}"
                                )));
                            }
                        }
                    }
                    ui.label(
                        RichText::new(logging::log_path(&self.paths).display().to_string())
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                });
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if self.log.is_empty() {
                            ui.label(RichText::new("No entries yet.").weak());
                        }
                        for line in &self.log {
                            ui.label(RichText::new(line).monospace().small());
                        }
                    });
                if ui.small_button("Clear").clicked() {
                    self.log.clear();
                }
            });
    }

    fn footer(&self, ui: &mut Ui) {
        ui.add_space(10.0);
        ui.separator();
        ui.label(
            RichText::new(format!(
                "Install folder: {}",
                self.paths.install_root.display()
            ))
            .small()
            .color(ui.visuals().weak_text_color()),
        );
        if self.paths.override_active {
            ui.label(
                RichText::new("Test mode: PHOENIX_HELPER_HOME is active")
                    .small()
                    .color(ORANGE),
            );
        }
        ui.label(
            RichText::new("Phoenix Helper · runs locally, no settings needed")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    }
}

impl eframe::App for PhoenixHelperApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background(&ctx);
        self.maybe_start_update_check(&ctx);
        self.tick_process_state(&ctx);
        self.tick_animations(&ctx);

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.header(ui);
                    self.update_card(ui, &ctx);
                    self.status_section(ui, &ctx);
                    self.actions_section(ui, &ctx);
                    self.discord_warning(ui, &ctx);
                    self.progress_section(ui);
                    self.message_section(ui, &ctx);
                    self.health_section(ui, &ctx);
                    self.log_section(ui);
                    self.footer(ui);
                    ui.add_space(8.0);
                });
        });
    }
}

// ---------------------------------------------------------------------------
// Install flow running on a worker thread
// ---------------------------------------------------------------------------

fn run_install(
    paths: &Paths,
    choice: install::VersionChoice,
    custom: String,
    snapshot: install::VersionCatalog,
    sender: &UiSender,
) -> anyhow::Result<String> {
    sender.log("Checking version info…");
    let mut catalog = snapshot;
    if catalog.latest.is_none() || catalog.recommended.is_none() {
        match install::fetch_catalog() {
            Ok(fresh) => catalog = fresh,
            Err(err) => sender.log(format!("Could not refresh version info: {err:#}")),
        }
    }

    let build = update::resolve_build(&choice, &custom, &catalog)?;
    sender.log(format!(
        "Selected version: {} ({})",
        build.version,
        build.source.label()
    ));
    if build.sha256.is_none() {
        sender.log("SHA-256 unknown for this version - the download can't be verified.");
    }

    if install::discord_running(paths) {
        anyhow::bail!("Discord is running. Close Discord first.");
    }

    let mut progress = {
        let sender = sender.clone();
        move |p: install::Progress| sender.send(Msg::Progress(p))
    };
    let report = install::install_build(paths, &build, &mut progress)?;
    drop(progress);

    match shortcut::refresh(paths) {
        Ok(Some(path)) => sender.log(format!("Launcher shortcut updated: {}", path.display())),
        Ok(None) => {}
        Err(err) => sender.log(format!(
            "Warning: could not create the Discord Phoenix shortcut: {err:#}"
        )),
    }

    if let Some(backup) = &report.backup {
        sender.log(format!("Old version backed up: {}", backup.display()));
    }
    sender.log(format!("Install folder: {}", report.target.display()));
    if report.verified {
        sender.log("SHA-256 verified.");
    } else {
        sender.log("Archive structure validated (no SHA-256 available for this version).");
    }
    for warning in &report.warnings {
        sender.log(format!("Warning: {warning}"));
    }
    let installed = crate::version::detect(paths)
        .version
        .unwrap_or_else(|| report.version.clone());
    Ok(format!("Installed Discord Phoenix {installed}"))
}

// ---------------------------------------------------------------------------
// Small UI helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum StatusKind {
    Ok,
    Warn,
    Err,
}

impl StatusKind {
    fn symbol(self) -> (&'static str, Color32) {
        match self {
            Self::Ok => ("✔", GREEN),
            Self::Warn => ("!", ORANGE),
            Self::Err => ("✖", RED),
        }
    }
}

/// Draws a status row; returns `true` if its button was clicked.
fn status_row(
    ui: &mut Ui,
    alpha: f32,
    kind: StatusKind,
    title: &str,
    detail: &str,
    action: Option<&str>,
) -> bool {
    let mut clicked = false;
    ui.scope(|ui| {
        ui.set_opacity(alpha);
        ui.horizontal(|ui| {
            let (symbol, color) = kind.symbol();
            ui.label(RichText::new(symbol).size(20.0).strong().color(color));
            ui.vertical(|ui| {
                ui.label(RichText::new(title).strong());
                if !detail.is_empty() {
                    ui.label(
                        RichText::new(detail)
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                }
                if let Some(label) = action {
                    clicked |= ui.small_button(label).clicked();
                }
            });
        });
    });
    clicked
}

fn render_shortcut_list(ui: &mut Ui, entries: &[shortcut::ClassifiedShortcut]) {
    for item in entries {
        let color = match item.status {
            shortcut::ShortcutStatus::Ok => GREEN,
            shortcut::ShortcutStatus::Wrong => RED,
            shortcut::ShortcutStatus::Duplicate => ORANGE,
            shortcut::ShortcutStatus::Stale => RED,
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(item.status.tag()).strong().color(color));
            ui.label(RichText::new(&item.entry.name).strong());
            if item.canonical {
                ui.label(RichText::new("(canonical)").small().color(GREEN));
            }
            ui.label(
                RichText::new(
                    item.entry
                        .target
                        .as_ref()
                        .map(|target| target.display().to_string())
                        .unwrap_or_else(|| "target unknown".into()),
                )
                .small()
                .monospace(),
            );
        });
    }
}
