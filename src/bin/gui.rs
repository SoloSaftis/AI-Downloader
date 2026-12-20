//! The AI Downloader window and tray icon. `--background` starts in the tray only.
#![cfg_attr(windows, windows_subsystem = "windows")]
use ai_downloader::store::{self, Item, Phase, Snapshot};
use ai_downloader::{apps, autostart, engine, human_size, human_time, sources};
use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, TrayIconBuilder, TrayIconEvent};

const ICON: &[u8] = include_bytes!("../../assets/icon.png");
const BG: Color32 = Color32::from_rgb(0x1F, 0x1F, 0x1F);
const PANEL: Color32 = Color32::from_rgb(0x27, 0x27, 0x27);
const TEXT: Color32 = Color32::from_rgb(0xF2, 0xF2, 0xF2);
const DIM: Color32 = Color32::from_rgb(0xB8, 0xB8, 0xB8);
const BLUE: Color32 = Color32::from_rgb(0x6E, 0xA8, 0xFE);
const ACCENT: Color32 = Color32::from_rgb(0x2F, 0x6F, 0xDE);
const GREEN: Color32 = Color32::from_rgb(0x6C, 0xCB, 0x7F);
const VIOLET: Color32 = Color32::from_rgb(0xB3, 0x9D, 0xFF);
const AMBER: Color32 = Color32::from_rgb(0xF0, 0xB9, 0x5A);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The same program does the downloading in the background, without a window.
    if args.first().map(String::as_str) == Some("worker") {
        let _ = engine::run_worker();
        return;
    }
    let background = args.iter().any(|a| a == "--background");
    let Ok(Some(lock)) = store::window_lock() else {
        if !background {
            let _ = store::request_show();
        }
        return;
    };
    let icon = eframe::icon_data::from_png_bytes(ICON).expect("icon");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AI Downloader")
            .with_app_id("ai-downloader")
            .with_icon(icon)
            .with_inner_size([1200.0, 640.0])
            .with_min_inner_size([940.0, 520.0])
            .with_visible(!background),
        ..Default::default()
    };
    let _ = eframe::run_native("AI Downloader", options, Box::new(move |cc| Ok(Box::new(App::new(cc, background, lock)))));
}

enum TrayAction {
    Open,
    PauseOrResume,
    Quit,
}

struct Shared {
    snap: Option<Result<Snapshot, String>>,
    tooltip: String,
}

struct App {
    shared: Arc<Mutex<Shared>>,
    tray_events: Receiver<TrayAction>,
    has_tray: bool,
    quitting: bool,
    add: Option<AddDialog>,
    settings: Option<SettingsDialog>,
    apps: Option<AppsDialog>,
    browse: Option<BrowseDialog>,
    confirm_remove: Option<String>,
    confirm_pause: bool,
    error: Option<String>,
    /// From AI_DOWNLOADER_OPEN, for screenshots and checks: add, add:<link>, apps, settings, pause, remove:<name>.
    open_on_start: Option<String>,
    #[cfg(windows)]
    tray: Option<tray_icon::TrayIcon>,
    _lock: std::fs::File,
}

#[cfg(windows)]
type WindowRef = isize;
#[cfg(not(windows))]
type WindowRef = ();

impl App {
    fn new(cc: &eframe::CreationContext, background: bool, lock: std::fs::File) -> Self {
        style(&cc.egui_ctx);
        let mut config = store::config().unwrap_or_default();
        if !config.autostart_offered {
            // Downloads take days; carrying on after a restart is what people expect.
            let _ = autostart::set(true);
            config.autostart_offered = true;
            let _ = store::save_config(&config);
        }
        let ctx = cc.egui_ctx.clone();
        let shared = Arc::new(Mutex::new(Shared { snap: None, tooltip: "AI Downloader".into() }));
        let (tx, rx) = channel();
        #[cfg(windows)]
        let window: WindowRef = window_handle(cc);
        let show = {
            let ctx = ctx.clone();
            #[cfg(windows)]
            let show = move || show_window(&ctx, window);
            #[cfg(not(windows))]
            let show = move || show_window(&ctx, ());
            show
        };
        let (has_tray, _tray) = make_tray(tx, ctx.clone(), shared.clone(), show.clone());
        if background && !has_tray {
            show();
        }
        start_poller(ctx, shared.clone(), show);
        App {
            shared,
            tray_events: rx,
            has_tray,
            quitting: false,
            add: None,
            settings: None,
            apps: None,
            browse: None,
            confirm_remove: None,
            confirm_pause: false,
            error: None,
            open_on_start: std::env::var("AI_DOWNLOADER_OPEN").ok(),
            #[cfg(windows)]
            tray: _tray,
            _lock: lock,
        }
    }
}

#[cfg(windows)]
fn window_handle(cc: &eframe::CreationContext) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Works even while the window is hidden and egui is not drawing.
fn show_window(ctx: &egui::Context, _window: WindowRef) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow};
        let h = _window as windows_sys::Win32::Foundation::HWND;
        if !h.is_null() {
            ShowWindow(h, SW_SHOW);
            ShowWindow(h, SW_RESTORE);
            SetForegroundWindow(h);
        }
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

fn tray_icon_image() -> Option<tray_icon::Icon> {
    let i = eframe::icon_data::from_png_bytes(ICON).ok()?;
    tray_icon::Icon::from_rgba(i.rgba, i.width, i.height).ok()
}

struct MenuIds {
    open: MenuId,
    pause: MenuId,
}

fn menu() -> (Menu, MenuIds) {
    let open = MenuItem::new("Open AI Downloader", true, None);
    let pause = MenuItem::new("Pause or resume downloads", true, None);
    let quit = MenuItem::new("Quit (downloads carry on)", true, None);
    let m = Menu::new();
    let _ = m.append_items(&[&open, &pause, &PredefinedMenuItem::separator(), &quit]);
    let ids = MenuIds { open: open.id().clone(), pause: pause.id().clone() };
    (m, ids)
}

fn route_events(tx: Sender<TrayAction>, ctx: egui::Context, ids: MenuIds, show: impl Fn() + Send + Sync + Clone + 'static) {
    {
        let (ctx, show) = (ctx.clone(), show.clone());
        let tx = Mutex::new(tx);
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let action = if e.id == ids.open {
                show();
                TrayAction::Open
            } else if e.id == ids.pause {
                TrayAction::PauseOrResume
            } else {
                // Quit has to reach the window even while it is hidden.
                show();
                TrayAction::Quit
            };
            let _ = tx.lock().unwrap().send(action);
            ctx.request_repaint();
        })));
    }
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, .. }
        | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = e
        {
            show();
        }
        ctx.request_repaint();
    }));
}

#[cfg(windows)]
fn make_tray(
    tx: Sender<TrayAction>,
    ctx: egui::Context,
    _shared: Arc<Mutex<Shared>>,
    show: impl Fn() + Send + Sync + Clone + 'static,
) -> (bool, Option<tray_icon::TrayIcon>) {
    let (m, ids) = menu();
    route_events(tx, ctx, ids, show);
    let tray = TrayIconBuilder::new().with_menu(Box::new(m)).with_tooltip("AI Downloader").with_menu_on_left_click(false);
    let tray = tray_icon_image().map(|i| tray.with_icon(i)).and_then(|t| t.build().ok());
    (tray.is_some(), tray)
}

/// On Linux the tray needs its own GTK loop.
#[cfg(not(windows))]
fn make_tray(
    tx: Sender<TrayAction>,
    ctx: egui::Context,
    shared: Arc<Mutex<Shared>>,
    show: impl Fn() + Send + Sync + Clone + 'static,
) -> (bool, Option<()>) {
    let (ok_tx, ok_rx) = channel();
    std::thread::spawn(move || {
        if gtk::init().is_err() {
            let _ = ok_tx.send(false);
            return;
        }
        let (m, ids) = menu();
        route_events(tx, ctx, ids, show);
        let builder = TrayIconBuilder::new().with_menu(Box::new(m)).with_tooltip("AI Downloader");
        let Some(tray) = tray_icon_image().map(|i| builder.with_icon(i)).and_then(|t| t.build().ok()) else {
            let _ = ok_tx.send(false);
            return;
        };
        let _ = ok_tx.send(true);
        glib::timeout_add_local(Duration::from_secs(2), move || {
            let tip = shared.lock().unwrap().tooltip.clone();
            let _ = tray.set_tooltip(Some(&tip));
            tray.set_title(Some(&tip));
            glib::ControlFlow::Continue
        });
        gtk::main();
    });
    (ok_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false), None)
}

/// Reads the progress once a second, restarts the worker if it stopped with work left,
/// and shows the window when the program is started a second time.
fn start_poller(ctx: egui::Context, shared: Arc<Mutex<Shared>>, show: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut last_start: Option<Instant> = None;
        let mut last_update_check: Option<Instant> = None;
        loop {
            if last_update_check.is_none_or(|t| t.elapsed() > Duration::from_secs(15 * 60)) {
                last_update_check = Some(Instant::now());
                std::thread::spawn(|| ai_downloader::runtime().block_on(ai_downloader::updates::check(false)));
            }
            let snap = store::snapshot().map_err(|e| format!("{e:#}"));
            if let Ok(s) = &snap {
                let open = s.rows.iter().any(|r| r.phase != Phase::Done);
                if open && !s.running && !s.paused && last_start.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
                    last_start = Some(Instant::now());
                    let _ = store::start_worker();
                }
            }
            let tip = match &snap {
                Ok(s) => tooltip(s),
                Err(_) => "AI Downloader".into(),
            };
            {
                let mut g = shared.lock().unwrap();
                g.snap = Some(snap);
                g.tooltip = tip;
            }
            if store::take_show_request() {
                show();
            }
            ctx.request_repaint();
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

fn tooltip(s: &Snapshot) -> String {
    let total: u64 = s.rows.iter().map(|r| r.total_bytes).sum();
    let done: u64 = s.rows.iter().map(|r| r.done_bytes).sum();
    let pct = if total > 0 { done as f64 * 100.0 / total as f64 } else { 100.0 };
    let state = if s.bytes_left == 0 {
        "everything downloaded".to_string()
    } else if s.paused {
        format!("paused at {pct:.0}%")
    } else {
        let rate = s.bytes_per_second.map(|b| format!(", {:.1} MB/s, {} left", b / 1e6, human_time(s.bytes_left as f64 / b)));
        format!("{pct:.0}%{}", rate.unwrap_or_default())
    };
    format!("AI Downloader: {state}")
}

fn style(ctx: &egui::Context) {
    #[cfg(windows)]
    if let Ok(font) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("ui".into(), Arc::new(egui::FontData::from_owned(font)));
        fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "ui".into());
        ctx.set_fonts(fonts);
    }
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut(|s| {
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = PANEL;
        s.visuals.override_text_color = Some(TEXT);
        s.visuals.extreme_bg_color = Color32::from_rgb(0x2B, 0x2B, 0x2B);
        s.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x38, 0x38, 0x38);
        s.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x45, 0x45, 0x45);
        for w in [&mut s.visuals.widgets.inactive, &mut s.visuals.widgets.hovered, &mut s.visuals.widgets.active] {
            w.corner_radius = CornerRadius::same(4);
        }
        s.spacing.button_padding = Vec2::new(14.0, 6.0);
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        // Scroll bars stay visible, so a list that goes on below is easy to see.
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        for (t, size) in [
            (egui::TextStyle::Body, 15.0),
            (egui::TextStyle::Button, 15.0),
            (egui::TextStyle::Small, 12.5),
            (egui::TextStyle::Heading, 22.0),
        ] {
            if let Some(f) = s.text_styles.get_mut(&t) {
                f.size = size;
            }
        }
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(a) = self.tray_events.try_recv() {
            match a {
                TrayAction::Open => {}
                TrayAction::PauseOrResume => {
                    let paused = store::queue().map(|q| q.paused).unwrap_or(false);
                    if let Err(e) = store::set_paused(!paused) {
                        self.error = Some(format!("{e:#}"));
                    }
                }
                TrayAction::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        let keep_in_tray = self.has_tray && store::config().map(|c| c.tray).unwrap_or(true);
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && keep_in_tray {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        let (snap, _tip) = {
            let g = self.shared.lock().unwrap();
            (g.snap.clone(), g.tooltip.clone())
        };
        #[cfg(windows)]
        if let Some(t) = &self.tray {
            let _ = t.set_tooltip(Some(&_tip));
        }

        let frame = egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(22, 18));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| match snap {
            None => {
                ui.label("Reading the downloads...");
            }
            Some(Err(e)) => {
                ui.heading("Could not read the downloads");
                ui.label(RichText::new(e).color(DIM));
            }
            Some(Ok(s)) => {
                if let Some(what) = self.open_on_start.take() {
                    self.open(&what, &s);
                }
                self.main_view(ui, &s)
            }
        });
        self.dialogs(ctx);
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

fn accent_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(ACCENT)
}

impl App {
    fn main_view(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        let open = s.rows.iter().filter(|r| r.phase != Phase::Done).count();
        let (headline, sub) = {
            let headline = if s.rows.is_empty() {
                "Nothing to download yet".to_string()
            } else if open == 0 {
                "Everything is downloaded".into()
            } else if s.paused {
                "Paused".into()
            } else if !s.running {
                "Starting...".into()
            } else if let Some(b) = s.bytes_per_second {
                format!("Downloading at {:.1} MB/s, all done in {}", b / 1e6, human_time(s.bytes_left as f64 / b))
            } else {
                "Downloading".into()
            };
            let mut sub = String::new();
            if open > 0 {
                sub += &format!("{} to go.  ", human_size(s.bytes_left));
            }
            sub += &format!("{} free.", human_size(s.free_bytes));
            if s.running && open > 0 {
                sub += "  The computer stays awake until it is finished.";
            }
            (headline, sub)
        };
        let width = |t: &str, size: f32| ui.painter().layout_no_wrap(t.into(), egui::FontId::proportional(size), TEXT).size().x;
        // Room for the buttons; when the text needs more, the buttons move to a row of their own.
        let narrow = width(&headline, 22.0).max(width(&sub, 15.0)) + 780.0 > ui.available_width();
        let text = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(headline.as_str()).size(22.0).strong());
                ui.label(RichText::new(sub.as_str()).color(DIM));
            });
        };
        if narrow {
            text(ui);
            ui.add_space(4.0);
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 36.0), Layout::right_to_left(Align::Center), |ui| {
                self.header_buttons(ui, s, open)
            });
        } else {
            ui.horizontal(|ui| {
                text(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.header_buttons(ui, s, open));
            });
        }
        ui.add_space(14.0);
        if s.rows.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "Press Browse models to find a model, Add download to paste a link, or Apps for a program to run them.",
                    )
                    .color(DIM),
                );
                ui.label(RichText::new(format!("Works with {}.", sources::SITES)).color(DIM).small());
            });
            return;
        }
        // Model and progress share the room that is left; the other columns have a fixed width.
        let fixed = [0.0, 0.0, 52.0, 150.0, 120.0, 120.0, 28.0];
        let gap = 12.0;
        let flexible = ((ui.available_width() - fixed.iter().sum::<f32>() - 6.0 * gap) / 2.0).max(110.0);
        let width = move |i: usize| if i < 2 { flexible } else { fixed[i] };
        let cell = |ui: &mut egui::Ui, i: usize, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.allocate_ui_with_layout(Vec2::new(width(i), 26.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(width(i));
                add(ui)
            });
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (i, h) in ["Model", "Progress", "", "Downloaded", "Done in", "Status", ""].iter().enumerate() {
                cell(ui, i, &mut |ui| {
                    ui.label(RichText::new(*h).color(DIM).small());
                });
            }
        });
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for r in &s.rows {
                ui.add(egui::Separator::default().spacing(10.0));
                let part = if r.total_bytes > 0 { r.done_bytes as f32 / r.total_bytes as f32 } else { 0.0 };
                let color = match r.phase {
                    Phase::Done => GREEN,
                    Phase::Downloading | Phase::Checking => BLUE,
                    Phase::Waiting => DIM,
                    _ => AMBER,
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    cell(ui, 0, &mut |ui| {
                        if r.app {
                            ui.label(RichText::new("APP").color(VIOLET).small().strong());
                        }
                        ui.add(egui::Label::new(&r.name).truncate()).on_hover_text(&r.page);
                    });
                    cell(ui, 1, &mut |ui| {
                        ui.add(egui::ProgressBar::new(part).desired_height(8.0).fill(color).corner_radius(4));
                    });
                    cell(ui, 2, &mut |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(format!("{}%", (part * 100.0).floor()))
                        });
                    });
                    cell(ui, 3, &mut |ui| {
                        ui.label(if r.phase == Phase::Done {
                            human_size(r.total_bytes)
                        } else {
                            format!("{} of {}", human_size(r.done_bytes), human_size(r.total_bytes))
                        });
                    });
                    cell(ui, 4, &mut |ui| {
                        ui.label(r.seconds_left.map(human_time).unwrap_or_default());
                    });
                    cell(ui, 5, &mut |ui| {
                        let l = ui.label(RichText::new(r.status()).color(color));
                        let l = match r.updates {
                            Some(m @ (store::Mode::Replace | store::Mode::KeepOld)) => {
                                l.on_hover_text(format!("New versions: {}.", m.label().to_lowercase()))
                            }
                            _ => l,
                        };
                        if let Some(p) = &r.problem {
                            l.on_hover_text(p);
                        }
                    });
                    cell(ui, 6, &mut |ui| {
                        let x = egui::Button::new(RichText::new("×").color(DIM).size(18.0)).frame(false);
                        if ui.add(x).on_hover_text("Remove from the list (files stay on disk)").clicked() {
                            self.confirm_remove = Some(r.name.clone());
                        }
                    });
                });
            }
        });
    }

    fn open(&mut self, what: &str, s: &Snapshot) {
        let (kind, arg) = what.split_once(':').unwrap_or((what, ""));
        match kind {
            "add" => {
                let mut d = AddDialog::new();
                if !arg.is_empty() {
                    d.link = arg.to_string();
                    d.look();
                }
                self.add = Some(d);
            }
            "apps" => self.apps = Some(AppsDialog::new(s)),
            "browse" => self.browse = Some(BrowseDialog::new(arg)),
            "settings" => self.settings = Some(SettingsDialog::new()),
            "pause" => self.confirm_pause = true,
            "remove" => self.confirm_remove = Some(arg.to_string()),
            "error" => self.error = Some(arg.to_string()),
            _ => {}
        }
    }

    fn header_buttons(&mut self, ui: &mut egui::Ui, s: &Snapshot, open: usize) {
        if ui.add(accent_button("Add download")).clicked() {
            self.add = Some(AddDialog::new());
        }
        if ui.button("Browse models").on_hover_text("Search the models on Hugging Face").clicked() {
            self.browse = Some(BrowseDialog::new(""));
        }
        if ui.button("Apps").on_hover_text("Programs that run the models: Ollama, LM Studio, llama.cpp, ...").clicked() {
            self.apps = Some(AppsDialog::new(s));
        }
        let label = if s.paused { "Resume" } else { "Pause" };
        if ui.add_enabled(open > 0, egui::Button::new(label)).clicked() {
            if s.paused {
                if let Err(e) = store::set_paused(false) {
                    self.error = Some(format!("{e:#}"));
                }
            } else {
                self.confirm_pause = true;
            }
        }
        if ui.button("Open folder").clicked() {
            let _ = std::fs::create_dir_all(&s.models_dir);
            let _ = open::that_detached(&s.models_dir);
        }
        if ui.button("Settings").clicked() {
            self.settings = Some(SettingsDialog::new());
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(name) = self.confirm_remove.clone() {
            let phase = self
                .shared
                .lock()
                .unwrap()
                .snap
                .as_ref()
                .and_then(|s| s.as_ref().ok())
                .and_then(|s| s.rows.iter().find(|r| r.name == name).map(|r| r.phase));
            let busy = matches!(phase, Some(Phase::Downloading | Phase::Checking));
            let answer = dialog(ctx, "remove", &format!("Remove {name}?"), |ui| {
                ui.label(if busy {
                    "It stops downloading. Files already downloaded stay on disk."
                } else {
                    "Files already downloaded stay on disk."
                });
                ok_cancel(ui, "Remove")
            });
            if let Some(ok) = answer {
                if ok && let Err(e) = store::remove(&name) {
                    self.error = Some(format!("{e:#}"));
                }
                self.confirm_remove = None;
            }
        }
        if self.confirm_pause {
            let answer = dialog(ctx, "pause", "Pause all downloads?", |ui| {
                ui.label("Everything already downloaded is kept, and files carry on where they stopped when you resume.");
                ok_cancel(ui, "Pause")
            });
            if let Some(ok) = answer {
                if ok && let Err(e) = store::set_paused(true) {
                    self.error = Some(format!("{e:#}"));
                }
                self.confirm_pause = false;
            }
        }
        if let Some(e) = self.error.clone() {
            let answer = dialog(ctx, "error", "Something went wrong", |ui| {
                ui.label(e);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| ui.button("OK").clicked().then_some(true)).inner
            });
            if answer.is_some() {
                self.error = None;
            }
        }
        if let Some(d) = &mut self.add
            && d.show(ctx)
        {
            if d.open_apps
                && let Some(Ok(s)) = self.shared.lock().unwrap().snap.as_ref()
            {
                self.apps = Some(AppsDialog::new(s));
            }
            self.add = None;
        }
        if let Some(d) = &mut self.settings
            && d.show(ctx)
        {
            self.settings = None;
        }
        if let Some(d) = &mut self.apps
            && d.show(ctx)
        {
            self.apps = None;
        }
        if let Some(d) = &mut self.browse
            && d.show(ctx)
        {
            if let Some(link) = d.chosen.take() {
                let mut add = AddDialog::new();
                add.link = link;
                add.look();
                self.add = Some(add);
            }
            self.browse = None;
        }
    }
}

fn dialog_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.style()).inner_margin(20).fill(PANEL)
}

/// A centred dialog. `body` returns Some(true) for OK and Some(false) for Cancel; Escape cancels.
fn dialog(ctx: &egui::Context, id: &str, title: &str, body: impl FnOnce(&mut egui::Ui) -> Option<bool>) -> Option<bool> {
    let m = egui::Modal::new(egui::Id::new(id)).frame(dialog_frame(ctx)).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.label(RichText::new(title).size(18.0).strong());
        ui.add_space(6.0);
        body(ui)
    });
    if m.inner.is_none() && m.should_close() { Some(false) } else { m.inner }
}

fn ok_cancel(ui: &mut egui::Ui, ok: &str) -> Option<bool> {
    ui.add_space(10.0);
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        if ui.add(accent_button(ok)).clicked() {
            return Some(true);
        }
        if ui.button("Cancel").clicked() {
            return Some(false);
        }
        None
    })
    .inner
}

struct AddDialog {
    link: String,
    message: String,
    looking: Option<Receiver<Result<sources::Found, String>>>,
    found: Option<sources::Found>,
    ticked: Vec<bool>,
    name: String,
    first: bool,
    lmstudio: bool,
    updates: store::Mode,
    focus: bool,
    /// Set when the person picked an app from the suggestions.
    open_apps: bool,
}

impl AddDialog {
    fn new() -> Self {
        Self {
            link: String::new(),
            message: format!("Paste a link to a model page or a file. Works with {}.", sources::SITES),
            looking: None,
            found: None,
            ticked: vec![],
            name: String::new(),
            first: false,
            lmstudio: true,
            updates: store::Mode::Off,
            focus: true,
            open_apps: false,
        }
    }

    fn look(&mut self) {
        let (tx, rx) = channel();
        let link = self.link.clone();
        std::thread::spawn(move || {
            let _ = tx.send(ai_downloader::runtime().block_on(sources::inspect(&link)).map_err(|e| format!("{e:#}")));
        });
        self.looking = Some(rx);
        self.found = None;
        self.message = "Looking up the files...".into();
    }

    /// True when the dialog should close.
    fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some(rx) = &self.looking
            && let Ok(r) = rx.try_recv()
        {
            self.looking = None;
            match r {
                Ok(f) => {
                    let several = f.several_sizes();
                    self.ticked = vec![!several; f.files.len()];
                    self.message = if several {
                        "The .gguf files are the same model in different sizes. Bigger means better answers but needs more memory. Tick the ones you want.".into()
                    } else {
                        "Everything is ticked; that is normally what you want.".into()
                    };
                    self.name = f.name.clone();
                    self.found = Some(f);
                }
                Err(e) => self.message = e,
            }
        }
        let mut close = false;
        let screen = ctx.content_rect();
        let m = egui::Modal::new(egui::Id::new("add")).frame(dialog_frame(ctx)).show(ctx, |ui| {
            ui.set_width((screen.width() - 120.0).clamp(420.0, 760.0));
            ui.label(RichText::new("Add download").size(18.0).strong());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let pressed = ui.add_enabled(self.looking.is_none(), egui::Button::new("Show files")).clicked();
                let edit = ui.add_sized(
                    [ui.available_width(), 30.0],
                    egui::TextEdit::singleline(&mut self.link).hint_text("https://huggingface.co/..."),
                );
                if self.focus {
                    edit.request_focus();
                    self.focus = false;
                }
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (pressed || entered) && !self.link.trim().is_empty() && self.looking.is_none() {
                    self.look();
                }
            });
            ui.add(egui::Label::new(RichText::new(&self.message).color(DIM)).wrap());
            if self.found.is_none() && self.looking.is_none() {
                ui.add_space(6.0);
                ui.label(RichText::new("Or get a program to run the models:").color(DIM));
                ui.horizontal_wrapped(|ui| {
                    for app in apps::APPS {
                        if ui.button(app.name).on_hover_text(app.about).clicked() {
                            self.open_apps = true;
                        }
                    }
                });
            }
            if let Some(f) = &self.found {
                egui::Frame::new().stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x3A, 0x3A, 0x3A))).inner_margin(8).show(
                    ui,
                    |ui| {
                        egui::ScrollArea::vertical()
                            .max_height((screen.height() - 400.0).max(120.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (file, t) in f.files.iter().zip(self.ticked.iter_mut()) {
                                    ui.checkbox(t, format!("{}   {}", file.path, human_size(file.size)));
                                }
                            });
                    },
                );
                ui.horizontal(|ui| {
                    ui.label("Folder name");
                    ui.add_sized([ui.available_width(), 28.0], egui::TextEdit::singleline(&mut self.name));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.first, "Download before the waiting ones");
                    if f.lmstudio.is_some() {
                        ui.checkbox(&mut self.lmstudio, "Show in LM Studio");
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("When a new version comes out");
                    mode_choice(ui, "add-updates", &mut self.updates);
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let chosen: Vec<_> = self
                    .found
                    .iter()
                    .flat_map(|f| f.files.iter().zip(&self.ticked).filter(|(_, t)| **t).map(|(f, _)| f.clone()))
                    .collect();
                let size: u64 = chosen.iter().map(|f| f.size).sum();
                let free = store::config().map(|c| store::free_space(&c.models_dir)).unwrap_or(0);
                if self.found.is_some() {
                    ui.label(
                        RichText::new(format!("{} files, {}.  {} free.", chosen.len(), human_size(size), human_size(free)))
                            .color(DIM),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!chosen.is_empty(), accent_button("Add")).clicked() {
                        let f = self.found.as_ref().unwrap();
                        let update = (self.updates != store::Mode::Off).then(|| store::Update {
                            sources: vec![ai_downloader::updates::source_for(&self.link, f, &chosen)],
                            mode: self.updates,
                        });
                        let item = Item {
                            name: self.name.trim().to_string(),
                            page: f.page.clone(),
                            files: chosen.clone(),
                            lmstudio: f.lmstudio.clone().filter(|_| self.lmstudio),
                            update,
                            last_checked: store::now(),
                            ..Default::default()
                        };
                        if size > free {
                            self.message = "There is not enough free space for these files.".into();
                        } else {
                            match store::add(item, self.first, false) {
                                Ok(()) => close = true,
                                Err(e) => self.message = format!("{e:#}"),
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        });
        close || self.open_apps || (m.should_close() && self.looking.is_none())
    }
}

struct SettingsDialog {
    folder: String,
    apps_folder: String,
    checking: Option<Receiver<String>>,
    autostart: bool,
    tray: bool,
    message: String,
}

impl SettingsDialog {
    fn new() -> Self {
        let c = store::config().unwrap_or_default();
        Self {
            folder: c.models_dir.display().to_string(),
            apps_folder: c.apps_dir.display().to_string(),
            checking: None,
            autostart: autostart::enabled(),
            tray: c.tray,
            message: String::new(),
        }
    }

    fn save(&self) -> anyhow::Result<()> {
        let path = std::path::PathBuf::from(self.folder.trim());
        let apps = std::path::PathBuf::from(self.apps_folder.trim());
        if !path.is_absolute() || !apps.is_absolute() {
            anyhow::bail!("Choose a full folder path.");
        }
        let mut c = store::config()?;
        c.models_dir = path;
        c.apps_dir = apps;
        c.tray = self.tray;
        store::save_config(&c)?;
        autostart::set(self.autostart)
    }

    fn show(&mut self, ctx: &egui::Context) -> bool {
        let mut close = false;
        if let Some(rx) = &self.checking
            && let Ok(m) = rx.try_recv()
        {
            self.message = m;
            self.checking = None;
        }
        let m = egui::Modal::new(egui::Id::new("settings")).frame(dialog_frame(ctx)).show(ctx, |ui| {
            ui.set_width(580.0);
            ui.label(RichText::new("Settings").size(18.0).strong());
            ui.add_space(6.0);
            let screen = ui.ctx().content_rect();
            egui::ScrollArea::vertical().max_height((screen.height() - 190.0).max(150.0)).show(ui, |ui| {
            ui.label("Models go to");
            ui.horizontal(|ui| {
                if ui.button("Browse").clicked()
                    && let Some(p) = rfd::FileDialog::new().set_directory(&self.folder).pick_folder()
                {
                    self.folder = p.display().to_string();
                }
                ui.add_sized([ui.available_width(), 28.0], egui::TextEdit::singleline(&mut self.folder));
            });
            ui.label(RichText::new("Each download gets its own folder in there.").color(DIM).small());
            ui.add_space(4.0);
            ui.label("Apps go to");
            ui.horizontal(|ui| {
                if ui.button("Browse").clicked()
                    && let Some(p) = rfd::FileDialog::new().set_directory(&self.apps_folder).pick_folder()
                {
                    self.apps_folder = p.display().to_string();
                }
                ui.add_sized([ui.available_width(), 28.0], egui::TextEdit::singleline(&mut self.apps_folder));
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Apps, and downloads set to follow new versions, look for them every 12 hours.").color(DIM).small());
                if ui.add_enabled(self.checking.is_none(), egui::Button::new("Look now")).clicked() {
                    let (tx, rx) = channel();
                    std::thread::spawn(move || {
                        let r = ai_downloader::runtime().block_on(ai_downloader::updates::check(true));
                        let _ = tx.send(match r {
                            Ok(n) if n.is_empty() => "Everything is up to date.".into(),
                            Ok(n) => n.join("\n"),
                            Err(e) => format!("{e:#}"),
                        });
                    });
                    self.checking = Some(rx);
                    self.message = "Looking for new versions...".into();
                }
            });
            ui.add_space(6.0);
            ui.checkbox(&mut self.autostart, "Start when I sign in, so downloads carry on after a restart");
            ui.checkbox(&mut self.tray, "Closing the window keeps AI Downloader in the system tray");
            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new("MCP server").strong());
            ui.label(RichText::new("Lets AI assistants such as Claude look at links, add downloads and follow them. Copy one of these into your assistant's setup:").color(DIM));
            let cli = mcp_command();
            ui.horizontal(|ui| {
                if ui.button("Copy for Claude Code").clicked() {
                    ui.ctx().copy_text(format!("claude mcp add ai-downloader -- \"{cli}\" mcp"));
                    self.message = "Copied. Paste it in a terminal.".into();
                }
                if ui.button("Copy JSON (Claude Desktop, Cursor, ...)").clicked() {
                    let json = serde_json::json!({"mcpServers": {"ai-downloader": {"command": cli, "args": ["mcp"]}}});
                    ui.ctx().copy_text(serde_json::to_string_pretty(&json).unwrap_or_default());
                    self.message = "Copied. Paste it into the assistant's MCP settings file.".into();
                }
            });
            ui.label(RichText::new(format!("Command: \"{cli}\" mcp")).color(DIM).small());
            });
            if !self.message.is_empty() {
                ui.label(RichText::new(&self.message).color(AMBER));
            }
            match ok_cancel(ui, "Save") {
                Some(true) => match self.save() {
                    Ok(()) => close = true,
                    Err(e) => self.message = format!("{e:#}"),
                },
                Some(false) => close = true,
                None => {}
            }
        });
        close || m.should_close()
    }
}

/// Programs that run the models, with the systems to download them for.
struct AppsDialog {
    platforms: Vec<[bool; 3]>,
    updates: store::Mode,
    /// Apps already in the list, with what happens to their new versions.
    have: Vec<(String, Option<store::Mode>)>,
    busy: Option<(usize, Receiver<Result<Item, String>>)>,
    message: String,
}

impl AppsDialog {
    fn new(s: &Snapshot) -> Self {
        let here = apps::PLATFORMS.iter().position(|p| p.0 == apps::this_platform()).unwrap_or(0);
        let mut mine = [false; 3];
        mine[here] = true;
        Self {
            platforms: vec![mine; apps::APPS.len()],
            updates: store::Mode::Replace,
            have: s.rows.iter().filter(|r| r.app).map(|r| (r.name.clone(), r.updates)).collect(),
            busy: None,
            message: format!("They go to {}.", s.apps_dir.display()),
        }
    }

    fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some((n, rx)) = &self.busy
            && let Ok(r) = rx.try_recv()
        {
            let app = &apps::APPS[*n];
            self.message = match r.map_err(anyhow::Error::msg).and_then(|item| store::add(item, true, true)) {
                Ok(()) => {
                    self.have.push((app.name.to_string(), Some(self.updates)));
                    format!("{} was added and is downloading.", app.name)
                }
                Err(e) => format!("{}: {e:#}", app.name),
            };
            self.busy = None;
        }
        let mut close = false;
        let m = egui::Modal::new(egui::Id::new("apps")).frame(dialog_frame(ctx)).show(ctx, |ui| {
            let screen = ui.ctx().content_rect();
            let full = (screen.width() - 80.0).min(860.0);
            ui.set_width(full);
            ui.label(RichText::new("Apps for running AI models offline").size(18.0).strong());
            ui.label(RichText::new("Each comes straight from its makers. Tick the systems you want it for.").color(DIM));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height((screen.height() - 340.0).max(120.0)).show(ui, |ui| {
                for (n, app) in apps::APPS.iter().enumerate() {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width((full - 520.0).clamp(200.0, 330.0));
                            ui.label(RichText::new(app.name).strong());
                            ui.add(egui::Label::new(RichText::new(app.about).color(DIM).small()).wrap());
                        });
                        let listed = self.have.iter().any(|h| h.0 == app.name);
                        if listed {
                            ui.label(RichText::new("In your list").color(GREEN));
                        } else {
                            for (k, (_, label)) in apps::PLATFORMS.iter().enumerate() {
                                ui.checkbox(&mut self.platforms[n][k], *label);
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(h) = self.have.iter_mut().find(|h| h.0 == app.name) {
                                if let Some(mode) = &mut h.1 {
                                    let before = *mode;
                                    short_mode_choice(ui, app.name, mode);
                                    if *mode != before
                                        && let Err(e) = store::set_update_mode(app.name, *mode)
                                    {
                                        self.message = format!("{e:#}");
                                    }
                                }
                            } else if matches!(&self.busy, Some((b, _)) if *b == n) {
                                ui.spinner();
                            } else {
                                let any = self.platforms[n].iter().any(|t| *t);
                                if ui.add_enabled(any && self.busy.is_none(), egui::Button::new("Add")).clicked() {
                                    let chosen: Vec<&'static str> = apps::PLATFORMS
                                        .iter()
                                        .zip(self.platforms[n])
                                        .filter(|(_, t)| *t)
                                        .map(|(p, _)| p.0)
                                        .collect();
                                    let keep = self.updates;
                                    let (tx, rx) = channel();
                                    std::thread::spawn(move || {
                                        let r = ai_downloader::runtime().block_on(apps::prepare(&apps::APPS[n], &chosen, keep));
                                        let _ = tx.send(r.map_err(|e| format!("{e:#}")));
                                    });
                                    self.busy = Some((n, rx));
                                    self.message = format!("Looking up the newest {}...", app.name);
                                }
                            }
                        });
                    });
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("When a new version comes out");
                mode_choice(ui, "apps-updates", &mut self.updates);
            });
            ui.label(
                RichText::new(
                    "New versions are looked for every 12 hours. Kept old versions go to an \"older\" folder, by date.",
                )
                .color(DIM)
                .small(),
            );
            ui.label(RichText::new(&self.message).color(DIM));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
        close || (m.should_close() && self.busy.is_none())
    }
}

/// Searches the models on Hugging Face; "Choose files" goes on to Add download.
struct BrowseDialog {
    query: String,
    sort: sources::Sort,
    gguf: bool,
    looking: Option<Receiver<Result<Vec<sources::ModelInfo>, String>>>,
    found: Vec<sources::ModelInfo>,
    message: String,
    focus: bool,
    /// The link of the model to download, once one was chosen.
    chosen: Option<String>,
}

impl BrowseDialog {
    fn new(query: &str) -> Self {
        let mut d = Self {
            query: query.to_string(),
            sort: sources::Sort::Trending,
            gguf: true,
            looking: None,
            found: vec![],
            message: String::new(),
            focus: true,
            chosen: None,
        };
        d.search();
        d
    }

    fn search(&mut self) {
        let (tx, rx) = channel();
        let (query, sort, gguf) = (self.query.clone(), self.sort, self.gguf);
        std::thread::spawn(move || {
            let r = ai_downloader::runtime().block_on(sources::search_models(&query, sort, gguf, 60));
            let _ = tx.send(r.map_err(|e| format!("{e:#}")));
        });
        self.looking = Some(rx);
        self.message = "Searching...".into();
    }

    /// True when the dialog should close.
    fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some(rx) = &self.looking
            && let Ok(r) = rx.try_recv()
        {
            self.looking = None;
            match r {
                Ok(found) => {
                    self.message = if found.is_empty() {
                        "No models found. Try other words, or untick GGUF only.".into()
                    } else {
                        format!("{} models. Choose files shows what is inside and how big it is.", found.len())
                    };
                    self.found = found;
                }
                Err(e) => self.message = e,
            }
        }
        let mut close = false;
        let screen = ctx.content_rect();
        let m = egui::Modal::new(egui::Id::new("browse")).frame(dialog_frame(ctx)).show(ctx, |ui| {
            let full = (screen.width() - 80.0).min(900.0);
            ui.set_width(full);
            ui.label(RichText::new("Browse models").size(18.0).strong());
            ui.label(RichText::new("Models on Hugging Face, the biggest place for open AI models.").color(DIM));
            ui.add_space(4.0);
            let mut again = false;
            ui.horizontal(|ui| {
                let button = ui.add_enabled(self.looking.is_none(), egui::Button::new("Search")).clicked();
                let edit = ui.add_sized(
                    [ui.available_width(), 30.0],
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Words such as qwen 8b, or leave empty for what is popular"),
                );
                if self.focus {
                    edit.request_focus();
                    self.focus = false;
                }
                again |= button || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            });
            ui.horizontal(|ui| {
                ui.label("Order");
                let before = (self.sort, self.gguf);
                egui::ComboBox::from_id_salt("browse-sort").selected_text(self.sort.label()).show_ui(ui, |ui| {
                    for s in sources::Sort::ALL {
                        ui.selectable_value(&mut self.sort, s, s.label());
                    }
                });
                ui.checkbox(&mut self.gguf, "GGUF only")
                    .on_hover_text("Models with .gguf files, which run in LM Studio, Ollama, llama.cpp, Jan and KoboldCpp.");
                again |= before != (self.sort, self.gguf);
            });
            if again && self.looking.is_none() {
                self.search();
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height((screen.height() - 330.0).max(120.0)).auto_shrink([false, true]).show(
                ui,
                |ui| {
                    for m in &self.found {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width((full - 280.0).max(200.0));
                                ui.add(egui::Label::new(RichText::new(&m.id).strong()).truncate()).on_hover_text(&m.id);
                                let mut facts = format!(
                                    "{} downloads  ·  {} likes  ·  made {}",
                                    sources::human_count(m.downloads),
                                    sources::human_count(m.likes),
                                    m.made
                                );
                                if let Some(t) = &m.task {
                                    facts += &format!("  ·  {}", t.replace('-', " "));
                                }
                                ui.add(egui::Label::new(RichText::new(facts).color(DIM).small()).truncate());
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(accent_button("Choose files")).clicked() {
                                    self.chosen = Some(m.link());
                                }
                                if ui.button("Page").on_hover_text("Open the model's page in your browser").clicked() {
                                    let _ = open::that_detached(m.link());
                                }
                            });
                        });
                    }
                },
            );
            ui.separator();
            ui.horizontal(|ui| {
                if self.looking.is_some() {
                    ui.spinner();
                }
                ui.label(RichText::new(&self.message).color(DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        });
        close || self.chosen.is_some() || m.should_close()
    }
}

/// A drop-down for what happens with new versions.
fn mode_choice(ui: &mut egui::Ui, id: &str, mode: &mut store::Mode) {
    egui::ComboBox::from_id_salt(id).selected_text(mode.label()).width(330.0).show_ui(ui, |ui| {
        for m in store::Mode::ALL {
            ui.selectable_value(mode, m, m.label());
        }
    });
}

/// A narrower drop-down, for the rows of the Apps window.
fn short_mode_choice(ui: &mut egui::Ui, id: &str, mode: &mut store::Mode) {
    egui::ComboBox::from_id_salt(id).selected_text(mode.short()).width(200.0).show_ui(ui, |ui| {
        for m in store::Mode::ALL {
            ui.selectable_value(mode, m, m.label());
        }
    });
}

/// The command line program next to this one, which runs the MCP server.
fn mcp_command() -> String {
    let name = if cfg!(windows) { "ai-downloader-cli.exe" } else { "ai-downloader-cli" };
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| name.into())
}
