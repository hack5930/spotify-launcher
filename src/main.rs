#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod artist;
mod auth;
mod cloud;
mod discord;
mod draw;
mod glass;
mod images;
mod lyrics;
mod lyrics_view;
mod manage;
mod pages;
mod player;
mod profile;
mod search;
mod server;

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::{Artist, Login, Play, Request, Shared, Song, Source};
use cloud::Cloud;
use discord::{Activity, Discord};
use draw::{GREEN, button, clock};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Vec2, pos2, vec2};
use eframe::{egui_wgpu, wgpu};
use glass::{Glass, Look};
use images::Images;
use lyrics::{Library, Wanted};
use lyrics_view::{Action, LyricsView};
use pages::{Filter, View};
use player::{Event, Player, Playing};

/// Second-level text: white that lets the glass through.
const SOFT: Color32 = Color32::from_rgba_premultiplied(178, 178, 178, 178);
/// Size of the cover in the window.
const COVER: f32 = 340.0;
const CARD_HEIGHT: f32 = 216.0;
/// How far the card reaches over the cover.
const CARD_OVER: f32 = 50.0;
/// Height of our own window bar.
const BAR: f32 = 48.0;
const ROW: f32 = 52.0;
/// Width of the bar with the tabs.
const TABS: f32 = 350.0;
/// Search starts by itself after this pause in typing.
const TYPING_PAUSE: Duration = Duration::from_millis(400);
/// One notch of the mouse wheel on the time bar, in seconds.
const WHEEL_SECONDS: f32 = 5.0;
/// One notch of the mouse wheel on the volume, in percent.
const WHEEL_PERCENT: f32 = 5.0;
/// The song jumps when the wheel rests this long, not on every notch.
const WHEEL_PAUSE: Duration = Duration::from_millis(250);

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .expect("assets/icon.png is a valid PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([900.0, 602.0])
            .with_decorations(false)
            .with_resizable(false)
            .with_maximize_button(false),
        wgpu_options: graphics(),
        ..Default::default()
    };
    eframe::run_native(
        "Spotify Launcher",
        options,
        Box::new(|cc| Ok(Box::new(Launcher::new(cc)))),
    )
}

/// Shows frames through the Windows compositor (DirectX 12 with DirectComposition).
/// The default, Vulkan, made the window flicker when the mouse moved over it.
fn graphics() -> egui_wgpu::WgpuConfiguration {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    let wanted = &mut setup.instance_descriptor;
    wanted.backends = wgpu::Backends::DX12;
    wanted.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    egui_wgpu::WgpuConfiguration {
        wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Home,
    Search,
    Library,
    Lyrics,
    SoundCloud,
    Profile,
}

/// Goes to Spotify or SoundCloud, whichever is on the player card.
#[derive(Clone, Copy)]
enum Command {
    Toggle,
    Next,
    Previous,
    Seek(Duration),
}

/// Who made the last sound. When one starts, the other gets paused.
#[derive(Default)]
struct Turn {
    on_cloud: bool,
    spotify_plays: bool,
    cloud_plays: bool,
}

#[derive(Debug, PartialEq)]
enum Heard {
    /// Show this on the player card.
    Show,
    /// Show it, and pause the other one.
    TakeOver,
    /// The other one is on the player card.
    Ignore,
}

impl Turn {
    fn hear(&mut self, cloud: bool, plays: bool) -> Heard {
        let before = if cloud {
            &mut self.cloud_plays
        } else {
            &mut self.spotify_plays
        };
        // Late reports from the one that was just told to pause do not count as a start.
        let started = !std::mem::replace(before, plays) && plays;
        if self.on_cloud == cloud {
            Heard::Show
        } else if started {
            self.on_cloud = cloud;
            Heard::TakeOver
        } else {
            Heard::Ignore
        }
    }
}

struct Launcher {
    shared: Arc<Mutex<Shared>>,
    requests: Sender<Request>,
    images: Images,
    library: Library,
    lyrics_view: LyricsView,
    glass: Glass,
    drift: f32,
    full_screen: bool,
    player: Option<Player>,
    /// Starts when its tab is opened the first time.
    cloud: Option<Cloud>,
    turn: Turn,
    page_loaded: bool,
    connected: bool,
    device: Option<String>,
    playing: Option<Playing>,
    /// The time bar is held down: which song, and how far along (0 to 1).
    seeking: Option<(String, f32)>,
    /// The wheel turned on the time bar: which song, where to, and when.
    wheeled: Option<(String, Duration, Instant)>,
    /// Picked before the player was ready. Starts as soon as it is.
    waiting: Option<Play>,
    /// Songs (URI and title) queued while nothing played.
    later: Vec<(String, String)>,
    volume: f32,
    muted: bool,
    tab: Tab,
    filter: Filter,
    /// Pages opened on top of the tab. The last one is on screen, Back closes it.
    open: Vec<View>,
    /// Which kind of results the Search tab shows.
    show: search::Show,
    recent: Vec<search::Recent>,
    /// The search box wants the keyboard.
    focus_search: bool,
    query: String,
    typed: String,
    typed_at: Option<Instant>,
    discord: Discord,
    /// The Discord application ID while it is typed.
    discord_typed: String,
    /// Picked in a menu, done after drawing.
    todo: Vec<manage::Do>,
    dialog: Option<manage::Dialog>,
    /// A song on its way to a new place in its playlist.
    dragged: Option<manage::Dragged>,
    /// Just opened, so its text wants the keyboard.
    dialog_opened: bool,
    /// Problems that stay, such as a second copy of the program.
    broken: Option<String>,
}

impl Launcher {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.set_theme(egui::Theme::Dark);
        round_corners(cc);
        manage::set_look(ctx);
        lyrics_view::add_font(ctx);
        let (shared, requests) = api::start(ctx.clone());
        let callbacks = requests.clone();
        let mut broken = None;
        let mut player = None;
        match server::start(move |query| {
            let _ = callbacks.send(Request::Callback(query));
        }) {
            Ok(()) => match Player::new(cc) {
                Ok(p) => player = Some(p),
                Err(e) => broken = Some(format!("Player did not start: {e}")),
            },
            Err(_) => broken = Some("Launcher is already open, or port 8898 is in use".into()),
        }
        Self {
            shared,
            requests,
            images: Images::new(ctx.clone()),
            library: Library::new(ctx.clone()),
            lyrics_view: LyricsView::default(),
            glass: Glass::new(cc, load_setting("glass", 0.4)),
            drift: 0.0,
            full_screen: false,
            player,
            cloud: None,
            turn: Turn::default(),
            page_loaded: false,
            connected: false,
            device: None,
            playing: None,
            seeking: None,
            wheeled: None,
            waiting: None,
            later: Vec::new(),
            volume: load_setting("volume", 0.5),
            muted: false,
            tab: Tab::Home,
            filter: Filter::default(),
            open: Vec::new(),
            show: search::Show::default(),
            recent: search::load_recent(),
            focus_search: false,
            query: String::new(),
            typed: String::new(),
            typed_at: None,
            discord: Discord::start(
                ctx.clone(),
                load_text("discord_id").filter(|id| discord::is_id(id)),
                load_text("discord_on").as_deref() == Some("1"),
            ),
            discord_typed: String::new(),
            todo: Vec::new(),
            dialog: None,
            dragged: None,
            dialog_opened: false,
            broken,
        }
    }

    fn ask(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    fn read_player(&mut self) {
        let events: Vec<_> = match &self.player {
            Some(p) => p.events.try_iter().collect(),
            None => return,
        };
        for event in events {
            match event {
                Event::Loaded => self.page_loaded = true,
                Event::NeedsToken => self.ask(Request::PlayerToken),
                Event::Ready(device) => {
                    self.device = Some(device);
                    if let Some(what) = self.waiting.take() {
                        self.play(what);
                    }
                }
                Event::NotReady => self.device = None,
                Event::State(playing) => self.spotify_plays(playing.map(|p| *p)),
                Event::Error(message) => {
                    self.shared.lock().unwrap().error = Some(format!("Player: {message}"));
                }
            }
        }
    }

    fn spotify_plays(&mut self, playing: Option<Playing>) {
        let plays = playing.as_ref().is_some_and(|p| !p.paused);
        match self.turn.hear(false, plays) {
            Heard::Show => {}
            Heard::Ignore => return,
            Heard::TakeOver => {
                if let Some(cloud) = &self.cloud {
                    cloud.pause();
                }
            }
        }
        let uri = |p: &Option<Playing>| {
            let p = p.as_ref()?;
            p.library_uri().map(str::to_owned)
        };
        let (old, new) = (uri(&self.playing), uri(&playing));
        if let Some(new) = new.filter(|new| old.as_ref() != Some(new)) {
            // Ask again for every new song. It may have changed on the phone.
            self.shared.lock().unwrap().saved.remove(&new);
        }
        self.playing = playing;
        if plays && let Some(device) = &self.device {
            // Spotify has a queue again, so it can take the songs that wait.
            for (uri, title) in std::mem::take(&mut self.later) {
                let device = device.clone();
                self.ask(Request::Queue { device, uri, title });
            }
        }
    }

    /// Spotify has no queue while nothing plays there. Then the song waits here.
    fn queue(&mut self, uri: String, title: String) {
        if let Some(device) = self.device.clone()
            && self.playing.is_some()
            && !self.turn.on_cloud
        {
            self.ask(Request::Queue { device, uri, title });
            return;
        }
        let text = format!("Added {title} to the queue");
        self.shared.lock().unwrap().notice = Some((text, Instant::now()));
        self.later.push((uri, title));
    }

    /// Play or pause. With nothing on the player, starts the songs that wait.
    fn toggle(&mut self) {
        if self.playing.is_some() {
            self.send(Command::Toggle);
        } else if !self.later.is_empty() {
            let songs = std::mem::take(&mut self.later).into_iter();
            self.play(Play::Songs {
                uris: songs.map(|(uri, _)| uri).collect(),
                position: 0,
            });
        }
    }

    /// Starts the SoundCloud tab when needed, and reads what plays there.
    fn read_cloud(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.tab == Tab::SoundCloud && self.cloud.is_none() && self.broken.is_none() {
            let volume = if self.muted { 0.0 } else { self.volume };
            match Cloud::new(frame, ctx, volume) {
                Ok(cloud) => self.cloud = Some(cloud),
                Err(e) => self.broken = Some(format!("SoundCloud did not start: {e}")),
            }
        }
        let Some(cloud) = &self.cloud else { return };
        for playing in cloud.states.try_iter() {
            match self.turn.hear(true, !playing.paused) {
                Heard::Show => {}
                Heard::Ignore => continue,
                Heard::TakeOver => {
                    // Spotify answers with an error when it has nothing to pause.
                    if let Some(player) = self.player.as_ref().filter(|_| self.turn.spotify_plays) {
                        player.pause();
                    }
                }
            }
            self.playing = Some(playing);
        }
    }

    fn play(&mut self, what: Play) {
        if let Some(cloud) = &self.cloud {
            cloud.pause();
        }
        match &self.device {
            Some(device) => self.ask(Request::Play {
                device: device.clone(),
                what,
            }),
            None => self.waiting = Some(what),
        }
    }

    fn send_volume(&self) {
        if let Some(p) = &self.player {
            p.set_volume(if self.muted { 0.0 } else { self.volume });
        }
        if let Some(c) = &self.cloud {
            c.set_volume(if self.muted { 0.0 } else { self.volume });
        }
    }

    /// The glass card with title and buttons. It floats over the lower edge of the cover.
    fn player_controls(&mut self, ui: &mut egui::Ui, area: Rect) {
        let inset = ((area.width() - 470.0) / 2.0).max(10.0);
        let card = Rect::from_min_max(
            pos2(area.left() + inset, area.top() + area.width() - CARD_OVER),
            pos2(
                area.right() - inset,
                area.top() + area.width() - CARD_OVER + CARD_HEIGHT,
            ),
        );
        self.glass.draw(ui.painter(), card, Look::panel(30.0));

        let waiting = match self.later.as_slice() {
            [(_, title)] => format!("Next: {title}"),
            songs => format!("{} songs wait. Press play", songs.len()),
        };
        let (title, artist) = match &self.playing {
            Some(p) => (p.title.as_str(), p.artist.as_str()),
            None if self.waiting.is_some() => ("Starting player...", ""),
            None if !self.later.is_empty() => ("Queue is ready", waiting.as_str()),
            None => ("Nothing playing", "Pick a song"),
        };
        let line = |y: f32, h: f32| {
            Rect::from_min_size(
                pos2(card.left() + 22.0, card.top() + y),
                vec2(card.width() - 44.0, h),
            )
        };
        let title = RichText::new(title)
            .font(lyrics_view::bold(19.0))
            .color(Color32::WHITE);
        // Room for the dots at the right, and as much at the left, so it stays in the middle.
        let place = line(14.0, 26.0).shrink2(vec2(26.0, 0.0));
        let album = self.playing.as_ref().and_then(|p| p.album.clone());
        let mut show = None;
        if let Some(album) = album.clone() {
            let label = egui::Label::new(title).truncate().sense(Sense::click());
            let response = ui.put(place, label);
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.on_hover_text("Go to album").clicked() {
                show = Some(View::Set(album));
            }
        } else {
            ui.put(place, egui::Label::new(title).truncate());
        }
        let by = self.playing.as_ref().map_or(Vec::new(), |p| p.by.clone());
        if by.is_empty() {
            let artist = RichText::new(artist).size(14.0).color(SOFT);
            ui.put(line(40.0, 20.0), egui::Label::new(artist).truncate());
        } else {
            let font = egui::FontId::proportional(14.0);
            let names: Vec<_> = by.iter().map(|a| a.name.as_str()).collect();
            let text = ui
                .painter()
                .layout_no_wrap(names.join(", "), font, Color32::WHITE);
            let row = line(40.0, 20.0);
            let left = row.center().x - (text.size().x / 2.0).min(row.width() / 2.0);
            let id = ui.scope_id().with("artists of the song");
            let at = pos2(left, row.top() + 1.0);
            // A bit wider than the text, so rounding does not cut it.
            let room = row.right() + 2.0 - left;
            if let Some(artist) = draw::artist_links(ui, id, &by, 14.0, at, room) {
                show = Some(View::Artist(artist));
            }
        }
        if let Some(view) = show {
            self.todo.push(manage::Do::Show(view));
        }
        let song = self.playing.as_ref().and_then(|p| {
            let uri = p.library_uri()?.to_string();
            Some((uri, p.title.clone()))
        });
        if let Some((uri, title)) = song {
            let at = pos2(line(0.0, 0.0).right() - 10.0, card.top() + 27.0);
            let id = ui.scope_id().with("song dots");
            let dots = draw::dots(ui, id, at, "More", false);
            let holder = self.shared.clone();
            self.song_menu(
                &holder.lock().unwrap(),
                &dots,
                Some(&dots),
                (&uri, &title),
                (&by, album.as_ref()),
                None,
            );
        }
        self.time_bar(ui, line(72.0, 5.0));

        let on = self.playing.is_some();
        let paused = self.playing.as_ref().is_none_or(|p| p.paused);
        let middle = pos2(card.center().x, card.top() + 126.0);
        let row = control_row(card.width());
        let side = vec2(row.skip_offset, 0.0);
        let glass = &self.glass;
        // Full screen sits at top-left, balanced with the song menu dots at top-right.
        let name = if self.full_screen {
            "Exit full screen (Esc)"
        } else {
            "Full screen (F11)"
        };
        let corner = pos2(line(0.0, 0.0).left() + 10.0, card.top() + 27.0);
        let inward = self.full_screen;
        let resize = button(ui, glass, name, corner, 12.0, true, |p, c, col| {
            draw::full_screen(p, c, col, inward)
        });
        let back = button(
            ui,
            glass,
            "Previous",
            middle - side,
            row.skip_r,
            on,
            |p, c, col| draw::skip(p, c, col, -1.0),
        );
        let name = if paused { "Play" } else { "Pause" };
        let toggle = button(
            ui,
            glass,
            name,
            middle,
            row.play_r,
            on || !self.later.is_empty(),
            |p, c, col| draw::play_pause(p, c, col, !paused),
        );
        let next = button(
            ui,
            glass,
            "Next",
            middle + side,
            row.skip_r,
            on,
            |p, c, col| draw::skip(p, c, col, 1.0),
        );
        let outer = vec2(row.outer_offset, 0.0);
        self.heart_button(ui, middle - outer, row.outer_r);
        self.loop_button(ui, middle + outer, row.outer_r);
        if toggle {
            self.toggle();
        }
        for (pressed, command) in [(back, Command::Previous), (next, Command::Next)] {
            if pressed {
                self.send(command);
            }
        }
        if resize {
            self.set_full_screen(ui.ctx(), !self.full_screen);
        }
        self.volume_row(ui, line(172.0, 30.0));
    }

    fn send(&self, command: Command) {
        send(self.turn.on_cloud, &self.player, &self.cloud, command);
    }

    /// Adds the current song to Liked Songs, or removes it. Also for songs Spotify picked itself.
    fn heart_button(&self, ui: &mut egui::Ui, center: egui::Pos2, radius: f32) {
        let uri = self.playing.as_ref().and_then(|p| p.library_uri());
        let (saved, cannot_save) = {
            let mut shared = self.shared.lock().unwrap();
            let saved = uri.and_then(|uri| {
                *shared.saved.entry(uri.into()).or_insert_with(|| {
                    self.ask(Request::CheckSaved(uri.into()));
                    None
                })
            });
            (saved == Some(true), shared.cannot_save)
        };
        let name = match (cannot_save, saved) {
            (true, _) => "Log in again to change Liked Songs",
            (_, true) => "Remove from Liked Songs",
            _ => "Add to Liked Songs",
        };
        let on = uri.is_some();
        let clicked = button(ui, &self.glass, name, center, radius, on, |p, c, color| {
            draw::heart(p, c, if saved { GREEN } else { color }, saved)
        });
        let Some(uri) = uri.filter(|_| clicked) else {
            return;
        };
        if cannot_save {
            self.ask(Request::Login);
            return;
        }
        self.like(uri, !saved);
    }

    fn loop_button(&mut self, ui: &mut egui::Ui, center: egui::Pos2, radius: f32) {
        let on = self.playing.is_some();
        let looping = self.playing.as_ref().is_some_and(|p| p.repeat_one);
        let name = if looping { "Stop looping" } else { "Loop song" };
        if draw::toggle_button(
            ui,
            &self.glass,
            name,
            center,
            radius,
            on,
            looping,
            draw::repeat_one,
        ) {
            self.set_repeat(!looping);
        }
    }

    fn set_repeat(&mut self, on: bool) {
        if self.turn.on_cloud {
            if let Some(cloud) = &self.cloud {
                cloud.set_repeat(on);
                if let Some(p) = &mut self.playing {
                    p.repeat_one = on;
                }
            }
            return;
        }
        let Some(device) = self.device.clone() else {
            self.shared.lock().unwrap().error = Some("Player is not ready yet".into());
            return;
        };
        if let Some(p) = &mut self.playing {
            p.repeat_one = on;
        }
        self.ask(Request::Repeat { device, on });
    }

    /// Replaces the bar of Windows: move the window, minimize, full screen, close.
    fn window_bar(&mut self, ui: &mut egui::Ui, full: Rect) {
        let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
        let grip = ui.interact(
            bar,
            ui.scope_id().with("window bar"),
            Sense::click_and_drag(),
        );
        if grip.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if grip.double_clicked() {
            self.set_full_screen(ui.ctx(), true);
        }
        let y = bar.top() + 25.0;
        draw::logo(ui.painter(), pos2(bar.left() + 28.0, y));
        ui.painter().text(
            pos2(bar.left() + 46.0, y),
            egui::Align2::LEFT_CENTER,
            "Spotify Launcher",
            lyrics_view::bold(13.0),
            SOFT,
        );

        let pill = Rect::from_min_max(
            pos2(bar.right() - 118.0, y - 15.0),
            pos2(bar.right() - 16.0, y + 15.0),
        );
        self.glass.draw(ui.painter(), pill, Look::panel(1000.0));
        let at = |i: f32| pos2(pill.center().x + i * 32.0, y);
        let glass = &self.glass;
        let minimize = draw::frame_button(ui, glass, "Minimize", at(-1.0), false, |p, c, s| {
            p.line_segment([c - vec2(4.5, 0.0), c + vec2(4.5, 0.0)], s);
        });
        let grow = draw::frame_button(ui, glass, "Fill the screen", at(0.0), false, |p, c, s| {
            let square = Rect::from_center_size(c, Vec2::splat(8.5));
            p.rect_stroke(square, 2.5, s, egui::StrokeKind::Middle);
        });
        let close = draw::frame_button(ui, glass, "Close", at(1.0), true, |p, c, s| {
            for d in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
                p.line_segment([c - d, c + d], s);
            }
        });
        if minimize {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if grow {
            self.set_full_screen(ui.ctx(), true);
        }
        if close {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn set_full_screen(&mut self, ctx: &egui::Context, on: bool) {
        self.full_screen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let (f11, escape) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if f11 || (escape && self.full_screen) {
            self.set_full_screen(ctx, !self.full_screen);
        }
        let find = ctx.input(|i| {
            let keys = [egui::Key::F, egui::Key::K, egui::Key::L];
            i.modifiers.command && keys.iter().any(|k| i.key_pressed(*k))
        });
        let can_find = self.dialog.is_none() && self.shared.lock().unwrap().login == Login::In;
        if find && can_find {
            if self.full_screen {
                self.set_full_screen(ctx, false);
            }
            self.tab = Tab::Search;
            self.open.clear();
            self.focus_search = true;
        }
        // The back button at the side of many mice.
        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1)) {
            self.open.pop();
        }
        // Space must still type in the search box and press focused buttons.
        let free = ctx.memory(|m| m.focused().is_none());
        if free && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            self.toggle();
        }
    }

    fn full_screen_view(&mut self, ui: &mut egui::Ui, full: Rect) {
        let below = CARD_HEIGHT - CARD_OVER;
        let side = (full.height() - below - 120.0)
            .min(full.width() * 0.34)
            .max(200.0);
        let area = Rect::from_center_size(
            pos2(full.left() + full.width() * 0.25, full.center().y),
            vec2(side, side + below),
        );
        self.scene(ui, full, Some(area));
        self.player_controls(ui, area);
        let words = Rect::from_min_max(
            pos2(full.left() + full.width() * 0.48, full.top() + 30.0),
            pos2(full.right() - full.width() * 0.05, full.bottom() - 30.0),
        );
        self.lyrics_panel(ui, words, (full.height() * 0.042).clamp(26.0, 60.0));
    }

    /// Draws the moving background and the cover. Everything else is glass on top.
    fn scene(&mut self, ui: &egui::Ui, full: Rect, area: Option<Rect>) {
        let playing = self.playing.as_ref().is_some_and(|p| !p.paused);
        if playing {
            // Its own clock, so the background rests while paused.
            self.drift += ui.input(|i| i.stable_dt).min(0.1);
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        let url = self.playing.as_ref().and_then(|p| p.cover.clone());
        // Asks for the image the first time.
        let tint = url.as_ref().and_then(|url| self.images.get_big(url));
        let layers = url.as_ref().and_then(|url| self.images.layers(url));
        // Bright covers get more shade, so white text stays readable.
        let light = tint.map_or(0.0, |(_, c)| c.r().max(c.g()).max(c.b()) as f32 / 75.0);
        let shade = if layers.is_some() {
            0.22 + 0.33 * light.min(1.0)
        } else {
            0.45
        };
        let cover = area.map(|a| Rect::from_min_size(a.min, Vec2::splat(a.width())));
        let painter = ui.painter();
        self.glass
            .begin(painter, full, self.drift, cover, layers.clone(), shade);
        if let Some(cover) = cover.filter(|_| layers.is_none()) {
            self.glass.draw(painter, cover, Look::panel(22.0));
            draw::draw_note(ui, cover.center() - vec2(0.0, CARD_OVER / 2.0));
        }
    }

    fn lyrics_panel(&mut self, ui: &mut egui::Ui, area: Rect, size: f32) {
        let Some(p) = &self.playing else {
            ui.put(
                area,
                egui::Label::new(
                    RichText::new("Play a song to see lyrics")
                        .size(18.0)
                        .color(SOFT),
                ),
            );
            return;
        };
        let lyrics = self.library.get(
            || Wanted {
                uri: p.uri.clone(),
                title: p.title.clone(),
                artist: p.first_artist.clone(),
                length: p.length,
            },
            &p.uri,
        );
        let action = self
            .lyrics_view
            .show(ui, area, size, &p.uri, &lyrics, p.position());
        match action {
            Some(Action::Seek(to)) => {
                send(
                    self.turn.on_cloud,
                    &self.player,
                    &self.cloud,
                    Command::Seek(to),
                );
            }
            Some(Action::Retry) => {
                let uri = p.uri.clone();
                self.library.retry(&uri);
            }
            None => {}
        }
        if !p.paused {
            // Often enough to light up the next line on time.
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }

    fn time_bar(&mut self, ui: &mut egui::Ui, bar: Rect) {
        ui.painter()
            .rect_filled(bar, 2.5, Color32::from_white_alpha(50));
        let Some(p) = self.playing.as_mut().filter(|p| !p.length.is_zero()) else {
            self.seeking = None;
            self.wheeled = None;
            return;
        };
        let response = ui.interact(
            bar.expand2(vec2(6.0, 10.0)),
            ui.scope_id().with("time"),
            Sense::click_and_drag(),
        );
        // The song only jumps on release, so the sound does not stutter while sliding.
        if let Some(part) = draw::scrub(&response, bar, &p.uri, &mut self.seeking) {
            let to = p.length.mul_f32(part);
            send(
                self.turn.on_cloud,
                &self.player,
                &self.cloud,
                Command::Seek(to),
            );
            p.moved_to(to);
        }
        if self.seeking.is_some() || self.wheeled.as_ref().is_some_and(|w| w.0 != p.uri) {
            self.wheeled = None;
        }
        // Also over the two clocks below the bar.
        let zone = Rect::from_min_max(bar.min - vec2(6.0, 10.0), bar.max + vec2(6.0, 20.0));
        let notches = draw::wheel(ui, zone);
        if notches != 0.0 && self.seeking.is_none() {
            let from = self.wheeled.as_ref().map_or(p.position(), |w| w.1);
            let to =
                (from.as_secs_f32() + notches * WHEEL_SECONDS).clamp(0.0, p.length.as_secs_f32());
            self.wheeled = Some((p.uri.clone(), Duration::from_secs_f32(to), Instant::now()));
        }
        if let Some((_, to, at)) = &self.wheeled {
            let left = WHEEL_PAUSE.saturating_sub(at.elapsed());
            if left.is_zero() {
                send(
                    self.turn.on_cloud,
                    &self.player,
                    &self.cloud,
                    Command::Seek(*to),
                );
                p.moved_to(*to);
                self.wheeled = None;
            } else {
                ui.ctx().request_repaint_after(left);
            }
        }
        let held = self.seeking.as_ref().filter(|(uri, _)| *uri == p.uri);
        let position = match (held, &self.wheeled) {
            (Some((_, part)), _) => p.length.mul_f32(*part),
            (None, Some((_, to, _))) => *to,
            _ => p.position(),
        };
        let part = position.as_secs_f32() / p.length.as_secs_f32();
        let done = Rect::from_min_size(bar.min, vec2(bar.width() * part, bar.height()));
        ui.painter()
            .rect_filled(done, 2.5, Color32::from_white_alpha(230));
        if held.is_some() || response.hovered() {
            let size = if held.is_some() { 8.0 } else { 6.0 };
            ui.painter()
                .circle_filled(done.right_center(), size, Color32::WHITE);
        }
        let font = egui::FontId::proportional(11.0);
        let y = bar.bottom() + 5.0;
        let painter = ui.painter();
        painter.text(
            pos2(bar.left(), y),
            egui::Align2::LEFT_TOP,
            clock(position),
            font.clone(),
            SOFT,
        );
        painter.text(
            pos2(bar.right(), y),
            egui::Align2::RIGHT_TOP,
            clock(p.length),
            font,
            SOFT,
        );
    }

    fn volume_row(&mut self, ui: &mut egui::Ui, row: Rect) {
        let silent = self.muted || self.volume == 0.0;
        let name = if self.muted { "Unmute" } else { "Mute" };
        let at = pos2(row.left() + 15.0, row.center().y);
        if button(ui, &self.glass, name, at, 15.0, true, |p, c, col| {
            draw::speaker(p, c, col, silent)
        }) {
            self.muted = !self.muted;
            self.send_volume();
        }
        let mut percent = if self.muted { 0.0 } else { self.volume * 100.0 };
        let track = Rect::from_min_max(
            pos2(row.left() + 40.0, row.top()),
            pos2(row.right() - 40.0, row.bottom()),
        );
        let slid = draw::slider(ui, &self.glass, "Volume", track, &mut percent);
        let notches = draw::wheel(ui, row);
        if notches != 0.0 {
            percent = (percent + notches * WHEEL_PERCENT).clamp(0.0, 100.0);
        }
        if slid || notches != 0.0 {
            self.volume = percent / 100.0;
            self.muted = false;
            self.send_volume();
        }
        ui.painter().text(
            row.right_center(),
            egui::Align2::RIGHT_CENTER,
            format!("{percent:.0}%"),
            egui::FontId::proportional(12.0),
            SOFT,
        );
    }

    fn login_panel(&self, ui: &mut egui::Ui, waiting: bool) {
        let area = ui.max_rect();
        let card = Rect::from_center_size(area.center(), vec2(400.0, 230.0));
        self.glass.draw(ui.painter(), card, Look::panel(34.0));
        let hint = if waiting {
            "Finish the login in your browser"
        } else {
            "Search songs and see your Liked Songs. Needs Premium"
        };
        let title = RichText::new("Log in to Spotify")
            .font(lyrics_view::bold(25.0))
            .color(Color32::WHITE);
        let row = |y: f32| Rect::from_center_size(card.center() + vec2(0.0, y), vec2(370.0, 34.0));
        ui.put(row(-60.0), egui::Label::new(title));
        ui.put(
            row(-22.0),
            egui::Label::new(RichText::new(hint).color(SOFT)),
        );
        let name = if waiting {
            "Open browser again"
        } else {
            "Log in"
        };
        let place = Rect::from_center_size(card.center() + vec2(0.0, 46.0), vec2(210.0, 44.0));
        let green = Color32::from_rgb(24, 170, 78);
        if draw::pill(
            ui,
            &self.glass,
            name,
            place,
            Some(green),
            self.broken.is_none(),
        ) {
            self.ask(Request::Login);
        }
    }

    fn log_out(&mut self) {
        if let Some(p) = &self.player {
            p.disconnect();
        }
        self.connected = false;
        self.device = None;
        self.playing = None;
        self.waiting = None;
        self.later.clear();
        self.open.clear();
        self.typed.clear();
        self.typed_at = None;
        self.query.clear();
        self.forget_recent();
        self.tab = Tab::Home;
        self.ask(Request::Logout);
    }

    fn library_panel(&mut self, ui: &mut egui::Ui) {
        let area = ui.max_rect();
        let bar = Rect::from_min_size(area.min, vec2(area.width(), 40.0));
        self.tabs(ui, Rect::from_min_size(bar.min, vec2(TABS, 40.0)));

        let me = Rect::from_min_max(pos2(bar.right() - 40.0, bar.top()), bar.max);
        self.profile_button(ui, me);
        let level = Rect::from_min_max(
            pos2(bar.left() + TABS + 10.0, bar.top()),
            pos2(me.left() - 10.0, bar.bottom()),
        );
        self.glass_slider(ui, level);
        if self.tab == Tab::SoundCloud {
            // The website is much wider. See `cloud_page`.
            return;
        }

        let mut top = bar.bottom() + 12.0;
        if self.tab == Tab::Search {
            self.search_box(
                ui,
                Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), 42.0)),
            );
            top += 54.0;
        }
        let panel = Rect::from_min_max(pos2(area.left(), top), area.max);
        self.glass.draw(ui.painter(), panel, Look::panel(28.0));
        if self.tab == Tab::Lyrics {
            self.lyrics_panel(ui, panel.shrink2(vec2(14.0, 6.0)), 24.0);
            return;
        }
        let inside = egui::UiBuilder::new().max_rect(panel.shrink2(vec2(10.0, 10.0)));
        ui.scope_builder(inside, |ui| match (self.tab, self.open.last().cloned()) {
            (_, Some(View::Set(set))) => self.set_page(ui, &set),
            (_, Some(View::Artist(artist))) => self.artist_page(ui, &artist),
            (Tab::Search, None) => self.search_page(ui),
            (Tab::Library, None) => self.library(ui),
            (Tab::Profile, None) => self.profile_page(ui),
            _ => self.home(ui),
        });
    }

    /// One glass bar. A brighter drop of glass slides to the chosen tab.
    fn tabs(&mut self, ui: &mut egui::Ui, bar: Rect) {
        self.glass.draw(ui.painter(), bar, Look::panel(1000.0));
        let names = [
            (Tab::Home, "Home", 0.0),
            (Tab::Search, "Search", 0.17),
            (Tab::Library, "Library", 0.355),
            (Tab::Lyrics, "Lyrics", 0.545),
            (Tab::SoundCloud, "SoundCloud", 0.725),
        ];
        let inner = bar.shrink(4.0);
        // The last number of each tab is where it starts, as part of the bar.
        let edge = |i: usize| names.get(i).map_or(1.0, |n| n.2) * inner.width();
        let place = |i: f32| {
            let (from, part) = (i.floor() as usize, i.fract());
            let x = |i| inner.left() + egui::lerp(edge(i)..=edge(i + 1), part);
            Rect::from_min_max(
                pos2(x(from), inner.top()),
                pos2(x(from + 1), inner.bottom()),
            )
        };
        let chosen = names.iter().position(|(t, ..)| *t == self.tab).unwrap_or(0) as f32;
        let id = ui.scope_id().with("tab drop");
        let at = ui.ctx().animate_value_with_time(id, chosen, 0.22);
        // The drop gets longer and flatter while it moves.
        let moving = (at - chosen).abs().min(1.0) * (1.0 - (at - chosen).abs().min(1.0)) * 4.0;
        let drop = place(at).expand2(vec2(7.0 * moving, -1.5 * moving));
        // The profile has its own button, so no tab is chosen then.
        if self.tab != Tab::Profile {
            self.glass.draw(ui.painter(), drop, Look::control(0.5));
        }
        for (i, (tab, name, _)) in names.into_iter().enumerate() {
            let rect = place(i as f32);
            let response = ui.interact(rect, ui.scope_id().with(name), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            let bright = self.tab == tab || response.hovered() || response.has_focus();
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                name,
                lyrics_view::bold(13.0),
                if bright { Color32::WHITE } else { SOFT },
            );
            if response.clicked() {
                if tab == Tab::Home && self.tab != tab {
                    // Songs played since then belong on Home too.
                    self.shared.lock().unwrap().lists.remove(&Source::Recent);
                }
                self.tab = tab;
                self.open.clear();
                self.focus_search = tab == Tab::Search;
            }
        }
    }

    /// The frame of the website, and two buttons it needs. Gives the place for the site itself.
    fn cloud_page(&self, ui: &mut egui::Ui, area: Rect) -> Rect {
        let pill = |x: f32, width: f32| {
            Rect::from_min_size(pos2(area.left() + x, area.top() + 3.0), vec2(width, 34.0))
        };
        let back = draw::pill(ui, &self.glass, "Back", pill(0.0, 80.0), None, true);
        let name = "SoundCloud home";
        let home = draw::pill(ui, &self.glass, name, pill(90.0, 150.0), None, true);
        if let Some(cloud) = &self.cloud {
            if back {
                cloud.back();
            }
            if home {
                cloud.home();
            }
        }
        let panel = Rect::from_min_max(area.min + vec2(0.0, 52.0), area.max);
        self.glass.draw(ui.painter(), panel, Look::panel(14.0));
        panel.shrink(6.0)
    }

    /// Like the slider in iOS 27: from more clear to more tinted.
    fn glass_slider(&mut self, ui: &mut egui::Ui, place: Rect) {
        self.glass.draw(ui.painter(), place, Look::panel(1000.0));
        let icon = pos2(place.left() + 18.0, place.center().y);
        draw::drop(ui.painter(), icon, SOFT, self.glass.level);
        let track = Rect::from_min_max(
            pos2(place.left() + 30.0, place.top() + 5.0),
            pos2(place.right() - 12.0, place.bottom() - 5.0),
        );
        let mut percent = self.glass.level * 100.0;
        if draw::slider(
            ui,
            &self.glass,
            "Glass: clear to tinted",
            track,
            &mut percent,
        ) {
            self.glass.level = percent / 100.0;
        }
    }

    fn show_cloud(&mut self, ui: &egui::Ui, place: Option<Rect>) {
        if let Some(cloud) = &mut self.cloud {
            cloud.show(place, ui.ctx().pixels_per_point());
        }
    }

    fn search_box(&mut self, ui: &mut egui::Ui, place: Rect) {
        self.glass.draw(ui.painter(), place, Look::panel(1000.0));
        draw::lens(
            ui.painter(),
            pos2(place.left() + 22.0, place.center().y),
            SOFT,
        );
        let edit = egui::TextEdit::singleline(&mut self.typed)
            .hint_text("What do you want to play?")
            .font(egui::FontId::proportional(16.0))
            .frame(egui::Frame::NONE)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY);
        let text = Rect::from_min_max(
            pos2(place.left() + 40.0, place.top() + 8.0),
            pos2(place.right() - 42.0, place.bottom() - 8.0),
        );
        let response = ui.put(text, edit);
        let mut changed = response.changed();
        if !self.typed.is_empty() {
            let at = pos2(place.right() - 22.0, place.center().y);
            let id = ui.scope_id().with("clear search");
            if draw::cross(ui, id, at, "Clear search") {
                self.typed.clear();
                self.focus_search = true;
                changed = true;
            }
        }
        if std::mem::take(&mut self.focus_search) {
            response.request_focus();
        }
        if changed {
            // Back from an opened page to the results.
            self.open.clear();
            self.typed_at = Some(Instant::now());
        }
        let entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(at) = self.typed_at {
            let left = TYPING_PAUSE.saturating_sub(at.elapsed());
            if entered || left.is_zero() || self.typed.trim().is_empty() {
                self.typed_at = None;
                self.query = self.typed.trim().to_string();
            } else {
                ui.ctx().request_repaint_after(left);
            }
        }
    }
}

impl eframe::App for Launcher {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.images.receive(ctx);
        self.read_player();
        self.read_cloud(ctx, frame);
        let (login, token, repeat_failed) = {
            let mut shared = self.shared.lock().unwrap();
            (
                shared.login,
                shared.player_token.take(),
                shared.repeat_failed.take(),
            )
        };
        if let Some(back) = repeat_failed
            && !self.turn.on_cloud
            && let Some(p) = &mut self.playing
            && p.repeat_one == !back
        {
            p.repeat_one = back;
        }
        if let Some(player) = &self.player {
            if login == Login::In && self.page_loaded && !self.connected {
                self.connected = true;
                player.connect(if self.muted { 0.0 } else { self.volume });
            }
            if login == Login::Out && self.connected {
                self.connected = false;
                self.device = None;
                self.playing = None;
                player.disconnect();
            }
            if let Some(token) = token {
                player.give_token(&token);
            }
        }
        let playing = self.playing.as_ref().filter(|p| !p.paused);
        self.discord.show(playing.map(Activity::new));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.keys(&ui.ctx().clone());
        let full = ui.max_rect();
        if self.full_screen {
            self.full_screen_view(ui, full);
            self.show_cloud(ui, None);
            self.work(&ui.ctx().clone());
            self.dialogs(ui.ctx());
            return;
        }
        let mut inner = full.shrink(16.0);
        inner.min.y = full.top() + BAR;
        let left = Rect::from_min_size(inner.min, vec2(COVER, inner.height()));
        let mut area = Rect::from_min_max(pos2(left.right() + 24.0, inner.top()), inner.max);
        let (login, error) = {
            let shared = self.shared.lock().unwrap();
            (shared.login, shared.error.clone())
        };
        let site = login == Login::In && self.tab == Tab::SoundCloud;
        self.scene(ui, full, (!site).then_some(left));
        self.window_bar(ui, full);
        if !site {
            self.player_controls(ui, left);
        }

        if let Some(message) = self.broken.clone().or(error) {
            let line = Rect::from_min_max(pos2(area.left(), area.bottom() - 32.0), area.max);
            area.max.y -= 42.0;
            let red = Color32::from_rgb(120, 24, 24);
            if draw::pill(ui, &self.glass, &message, line, Some(red), true) {
                self.shared.lock().unwrap().error = None;
            }
        } else if let Some(text) = self.notice(ui.ctx()) {
            let line = Rect::from_min_max(pos2(area.left(), area.bottom() - 32.0), area.max);
            area.max.y -= 42.0;
            let green = Color32::from_rgb(24, 120, 62);
            if draw::pill(ui, &self.glass, &text, line, Some(green), true) {
                self.shared.lock().unwrap().notice = None;
            }
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| match login {
            Login::In => self.library_panel(ui),
            other => self.login_panel(ui, other == Login::Waiting),
        });
        // The tab can change while it is drawn. Then the site waits for the next frame.
        let place = (site && self.tab == Tab::SoundCloud).then(|| {
            let wide = Rect::from_min_max(pos2(inner.left(), area.top()), area.max);
            self.cloud_page(ui, wide)
        });
        self.show_cloud(ui, place);
        self.glass.window_rim(ui.painter());
        self.work(&ui.ctx().clone());
        self.dialogs(ui.ctx());
    }

    fn on_exit(&mut self) {
        save_setting("volume", self.volume);
        save_setting("glass", self.glass.level);
    }
}

fn send(on_cloud: bool, player: &Option<Player>, cloud: &Option<Cloud>, command: Command) {
    if on_cloud {
        let Some(c) = cloud else { return };
        match command {
            Command::Toggle => c.toggle(),
            Command::Next => c.next(),
            Command::Previous => c.previous(),
            Command::Seek(to) => c.seek(to),
        }
    } else if let Some(p) = player {
        match command {
            Command::Toggle => p.toggle(),
            Command::Next => p.next(),
            Command::Previous => p.previous(),
            Command::Seek(to) => p.seek(to),
        }
    }
}

/// A window without the Windows bar has square corners, unless we ask for round ones.
fn round_corners(cc: &eframe::CreationContext<'_>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = cc.window_handle() else {
        return;
    };
    if let RawWindowHandle::Win32(window) = handle.as_raw() {
        let round = DWMWCP_ROUND;
        // Windows 10 does not know this. Corners stay square there.
        let _ = unsafe {
            DwmSetWindowAttribute(
                HWND(window.hwnd.get() as _),
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const round).cast(),
                size_of_val(&round) as u32,
            )
        };
    }
}

/// Settings are small files with one value each.
fn setting_file(name: &str) -> std::path::PathBuf {
    auth::data_dir().join(format!("{name}.txt"))
}

fn save_setting(name: &str, value: f32) {
    save_text(name, &value.to_string());
}

fn save_text(name: &str, text: &str) {
    if std::fs::create_dir_all(auth::data_dir()).is_ok() {
        let _ = std::fs::write(setting_file(name), text);
    }
}

fn load_text(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(setting_file(name)).ok()?;
    Some(text.trim().to_string())
}

fn load_setting(name: &str, default: f32) -> f32 {
    load_text(name)
        .and_then(|text| text.parse::<f32>().ok())
        .filter(|v| (0.0..=1.0).contains(v))
        .unwrap_or(default)
}

struct ControlRow {
    skip_offset: f32,
    outer_offset: f32,
    play_r: f32,
    skip_r: f32,
    outer_r: f32,
}

/// Symmetric offsets and radii for Heart, Previous, Play, Next, and Loop.
fn control_row(card_width: f32) -> ControlRow {
    let usable = card_width - 44.0;
    let scale = (usable / 240.0).min(1.0);
    let play_r = 28.0 * scale;
    let skip_r = 21.0 * scale;
    let outer_r = 16.0 * scale;
    let outer_offset = usable / 2.0 - outer_r + 1.0;
    let skip_offset = ((play_r + outer_offset - outer_r) / 2.0).min(66.0);
    ControlRow {
        skip_offset,
        outer_offset,
        play_r,
        skip_r,
        outer_r,
    }
}

/// Songs to send to Spotify, so Next and Previous follow the list.
fn queue_around(songs: &[Song], picked: usize) -> (Vec<String>, usize) {
    let start = picked.saturating_sub(20);
    let end = (picked + 80).min(songs.len());
    let playable = |s: &&Song| s.playable;
    // One blocked song would make Spotify refuse the whole list.
    let position = songs[start..picked].iter().filter(playable).count();
    let uris = songs[start..end].iter().filter(playable);
    (uris.map(|s| s.uri.clone()).collect(), position)
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    ui.label(RichText::new(text).size(14.0).color(SOFT));
}

struct RowHit {
    play: bool,
    row: egui::Response,
    dots: egui::Response,
    /// The clicked name.
    artist: Option<Artist>,
}

fn song_row(
    ui: &mut egui::Ui,
    song: &Song,
    now: bool,
    image: Option<egui::TextureId>,
    can_drag: bool,
) -> RowHit {
    let size = vec2(ui.available_width() - 8.0, ROW);
    let sense = if can_drag {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let name = format!("{}, {}", song.title, song.artist);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, song.playable, &name));
    let dots_at = pos2(rect.right() - 18.0, rect.center().y);
    let lit = ui.rect_contains_pointer(rect);
    let id = response.id.with("dots");
    if song.playable && (response.hovered() || response.has_focus() || lit) {
        ui.painter()
            .rect_filled(rect, 16.0, Color32::from_white_alpha(26));
    }
    let cover = Rect::from_min_size(rect.min + vec2(6.0, 6.0), Vec2::splat(ROW - 12.0));
    match image {
        Some(id) => egui::Image::new((id, cover.size()))
            .corner_radius(9)
            .paint_at(ui, cover),
        None => {
            ui.painter()
                .rect_filled(cover, 9.0, Color32::from_white_alpha(14));
        }
    }
    let color = match (song.playable, now) {
        (false, _) => Color32::from_white_alpha(90),
        (_, true) => GREEN,
        _ => Color32::WHITE,
    };
    let left = cover.right() + 12.0;
    let right = rect.right() - 82.0;
    one_line(
        ui,
        &song.title,
        15.0,
        color,
        pos2(left, rect.top() + 8.0),
        right - left,
    );
    let at = pos2(left, rect.top() + 28.0);
    let artist = if song.by.is_empty() {
        one_line(ui, &song.artist, 12.0, SOFT, at, right - left);
        None
    } else {
        let id = response.id.with("artists");
        draw::artist_links(ui, id, &song.by, 12.0, at, right - left)
    };
    ui.painter().text(
        pos2(rect.right() - 40.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        clock(song.length),
        egui::FontId::proportional(12.0),
        SOFT,
    );
    let dots = draw::dots(ui, id, dots_at, "More", lit);
    if song.playable {
        return RowHit {
            play: response.clicked(),
            row: response,
            dots,
            artist,
        };
    }
    RowHit {
        play: false,
        row: response.on_hover_text("Not available on Spotify in your country"),
        dots,
        artist,
    }
}

fn one_line(ui: &egui::Ui, text: &str, size: f32, color: Color32, at: egui::Pos2, width: f32) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        egui::FontId::proportional(size),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(at, galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_start_takes_over() {
        let mut turn = Turn::default();
        assert_eq!(turn.hear(false, true), Heard::Show);
        assert_eq!(turn.hear(true, true), Heard::TakeOver);
        // Spotify was still playing when it was told to pause.
        assert_eq!(turn.hear(false, true), Heard::Ignore);
        assert_eq!(turn.hear(false, false), Heard::Ignore);
        assert_eq!(turn.hear(true, true), Heard::Show);
        assert_eq!(turn.hear(false, true), Heard::TakeOver);
        assert_eq!(turn.hear(true, true), Heard::Ignore);
    }

    #[test]
    fn control_row_never_overlaps() {
        for width in [180.0_f32, 252.0, 286.0, 320.0, 414.0, 470.0] {
            let r = control_row(width);
            // Leave room for the hover/press swell of one button (1.5 * 1.4 = 2.1).
            let play_to_skip = r.skip_offset - r.play_r - r.skip_r;
            let skip_to_outer = r.outer_offset - r.outer_r - (r.skip_offset + r.skip_r);
            assert!(play_to_skip > 2.5, "width {width}: {play_to_skip}");
            assert!(skip_to_outer > 2.5, "width {width}: {skip_to_outer}");
            assert!(r.outer_offset + r.outer_r < width / 2.0, "width {width}");
        }
    }

    #[test]
    fn queue_keeps_the_picked_song() {
        let songs: Vec<_> = (0..200)
            .map(|i| Song {
                uri: i.to_string(),
                playable: i != 3,
                ..Default::default()
            })
            .collect();
        for picked in [0, 5, 50, 199] {
            let (uris, position) = queue_around(&songs, picked);
            assert_eq!(uris[position], picked.to_string());
            assert!(uris.len() <= 100);
        }
    }
}
