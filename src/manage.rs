//! Menus and small windows to manage songs and playlists.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Popup, Rect, Response, RichText, Ui, pos2, vec2};

use super::{Launcher, SOFT};
use crate::api::{Artist, Edit, Kind, Request, Set, Shared, Song, Source};
use crate::draw::GREEN;
use crate::lyrics_view::bold;
use crate::pages::View;

/// How long "Added to ..." stays.
const NOTICE: Duration = Duration::from_secs(4);
const RED: Color32 = Color32::from_rgb(190, 48, 44);

/// Picked in a menu. Done after the page is drawn, because drawing holds the lists.
pub enum Do {
    CheckSaved(String),
    /// The menu lists all playlists.
    NeedPlaylists,
    Like(String, bool),
    Queue {
        uri: String,
        title: String,
    },
    Edit(Edit),
    Ask(Dialog),
    Show(View),
    Login,
}

pub enum Dialog {
    /// A new playlist, with this song when there is one.
    New {
        name: String,
        song: Option<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    /// Delete an own playlist, or take a playlist or album out of the library.
    Delete(Set),
}

pub struct Dragged {
    pub source: Source,
    /// Its place at Spotify when the drag began.
    pub place: usize,
    pub title: String,
}

/// A song inside a playlist the user may change.
pub struct Here<'a> {
    pub id: &'a str,
    pub songs: &'a [Song],
    pub at: usize,
    /// More songs are on their way, so places could still change.
    pub busy: bool,
}

impl Launcher {
    pub fn song_menu(
        &mut self,
        shared: &Shared,
        row: &Response,
        dots: Option<&Response>,
        (uri, title): (&str, &str),
        (artists, album): (&[Artist], Option<&Set>),
        here: Option<Here<'_>>,
    ) {
        let todo = &mut self.todo;
        menu(row, dots, |ui| {
            if ui.button("Add to queue").clicked() {
                todo.push(Do::Queue {
                    uri: uri.into(),
                    title: title.into(),
                });
            }
            if shared.cannot_save {
                login(ui, "Log in again to change Liked Songs", todo);
            } else {
                let saved = shared.saved.get(uri).copied();
                if saved.is_none() {
                    todo.push(Do::CheckSaved(uri.into()));
                }
                let saved = saved.flatten() == Some(true);
                let text = if saved {
                    "Remove from Liked Songs"
                } else {
                    "Add to Liked Songs"
                };
                if ui.button(text).clicked() {
                    todo.push(Do::Like(uri.into(), !saved));
                }
            }
            if !artists.is_empty() || album.is_some() {
                ui.separator();
            }
            for artist in artists.iter().take(5) {
                let text = match artists {
                    [_] => "Go to artist".into(),
                    _ => format!("Go to {}", short(&artist.name)),
                };
                if ui.button(text).clicked() {
                    todo.push(Do::Show(View::Artist(artist.clone())));
                }
            }
            if let Some(album) = album
                && ui.button("Go to album").clicked()
            {
                todo.push(Do::Show(View::Set(album.clone())));
            }
            ui.separator();
            if shared.cannot_edit {
                login(ui, "Log in again to change playlists", todo);
                return;
            }
            todo.push(Do::NeedPlaylists);
            ui.menu_button("Add to playlist", |ui| {
                style(ui);
                if ui.button("New playlist...").clicked() {
                    todo.push(Do::Ask(Dialog::New {
                        name: title.into(),
                        song: Some(uri.into()),
                    }));
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for set in shared.playlists().filter(|s| s.editable) {
                            let Source::Playlist(id) = &set.source else {
                                continue;
                            };
                            let list = shared.lists.get(&set.source);
                            let inside =
                                list.is_some_and(|l| l.songs.iter().any(|s| s.kept == uri));
                            let button = egui::Button::new(short(&set.title));
                            if ui
                                .add_enabled(!inside, button)
                                .on_disabled_hover_text("Already in this playlist")
                                .clicked()
                            {
                                todo.push(Do::Edit(Edit::Add {
                                    id: id.clone(),
                                    title: set.title.clone(),
                                    song: uri.into(),
                                }));
                            }
                        }
                    });
            });
            let Some(Here {
                id,
                songs,
                at,
                busy,
            }) = here
            else {
                return;
            };
            ui.separator();
            let place = |i: usize| songs[i].place;
            let moves = [
                ("Move to top", at > 0, 0),
                ("Move up", at > 0, place(at.saturating_sub(1))),
                (
                    "Move down",
                    at + 1 < songs.len(),
                    place((at + 1).min(songs.len() - 1)) + 1,
                ),
            ];
            for (text, possible, before) in moves {
                let button = egui::Button::new(text);
                if ui.add_enabled(possible && !busy, button).clicked() {
                    todo.push(Do::Edit(Edit::Move {
                        id: id.into(),
                        from: place(at),
                        before,
                    }));
                }
            }
            // Spotify removes by song, not by place.
            let copies = songs.iter().filter(|s| s.kept == uri).count();
            let text = if copies > 1 {
                format!("Remove from this playlist ({copies} copies)")
            } else {
                "Remove from this playlist".into()
            };
            if ui.add_enabled(!busy, egui::Button::new(text)).clicked() {
                todo.push(Do::Edit(Edit::Remove {
                    id: id.into(),
                    song: uri.into(),
                }));
            }
        });
    }

    pub fn set_menu(
        &mut self,
        shared: &Shared,
        row: &Response,
        dots: Option<&Response>,
        set: &Set,
    ) {
        let Some(uri) = &set.uri else { return };
        let in_library = shared.shelves.values().flat_map(|s| &s.sets);
        let in_library = in_library.into_iter().any(|s| s.source == set.source);
        let todo = &mut self.todo;
        menu(row, dots, |ui| {
            let album = matches!(set.source, Source::Album(_));
            if (album && shared.cannot_save) || (!album && shared.cannot_edit) {
                login(ui, "Log in again to change your library", todo);
                return;
            }
            // Found by a search, so it may not be in the library yet.
            if !set.owned && !in_library && shared.saved.get(uri) != Some(&Some(true)) {
                todo.push(Do::CheckSaved(uri.clone()));
                if ui.button("Add to library").clicked() {
                    todo.push(Do::Like(uri.clone(), true));
                }
                return;
            }
            if let (true, Source::Playlist(id)) = (set.owned, &set.source) {
                if ui.button("Rename...").clicked() {
                    todo.push(Do::Ask(Dialog::Rename {
                        id: id.clone(),
                        name: set.title.clone(),
                    }));
                }
                if ui.button("Delete playlist...").clicked() {
                    todo.push(Do::Ask(Dialog::Delete(set.clone())));
                }
            } else if ui.button("Remove from library...").clicked() {
                todo.push(Do::Ask(Dialog::Delete(set.clone())));
            }
        });
    }

    /// Does what was picked in the menus.
    pub fn work(&mut self, ctx: &egui::Context) {
        for task in std::mem::take(&mut self.todo) {
            match task {
                Do::CheckSaved(uri) => {
                    let mut shared = self.shared.lock().unwrap();
                    if !shared.saved.contains_key(&uri) {
                        shared.saved.insert(uri.clone(), None);
                        self.ask(Request::CheckSaved(uri));
                    }
                }
                Do::NeedPlaylists => {
                    self.need_sets(&mut self.shared.lock().unwrap(), Kind::Playlists);
                }
                Do::Like(uri, on) => self.like(&uri, on),
                Do::Queue { uri, title } => self.queue(uri, title),
                // More songs of this list are on their way. Changing it now would mix up places.
                Do::Edit(edit) if self.list_is_loading(&edit) => self.todo.push(Do::Edit(edit)),
                Do::Edit(edit) => self.edit(edit),
                Do::Ask(dialog) => {
                    self.dialog = Some(dialog);
                    self.dialog_opened = true;
                }
                Do::Show(view) => self.show_view(ctx, view),
                Do::Login => self.ask(Request::Login),
            }
        }
    }

    fn list_is_loading(&self, edit: &Edit) -> bool {
        let (Edit::Move { id, .. } | Edit::Remove { id, .. }) = edit else {
            return false;
        };
        let shared = self.shared.lock().unwrap();
        let list = shared.lists.get(&Source::Playlist(id.clone()));
        list.is_some_and(|l| l.loading)
    }

    /// Shows where the dragged song would land, and moves it there on release.
    /// `shown` holds the songs on the screen, with their rows.
    pub fn drag_song(&mut self, ui: &Ui, source: &Source, songs: &[Song], shown: &[(usize, Rect)]) {
        let Some(dragged) = self.dragged.as_ref().filter(|d| d.source == *source) else {
            return;
        };
        let (down, released, stop, at) = ui.input(|i| {
            let p = &i.pointer;
            let stop = i.key_pressed(egui::Key::Escape);
            (p.primary_down(), p.primary_released(), stop, p.latest_pos())
        });
        let (Some(at), Source::Playlist(id)) = (at, source) else {
            self.dragged = None;
            return;
        };
        if stop || !(down || released) {
            self.dragged = None;
            return;
        }
        // The clip area is as wide as the window, so the width comes from the rows.
        let mut view = ui.clip_rect();
        if let Some((_, row)) = shown.first() {
            view = view.intersect(Rect::everything_right_of(row.left()));
            view = view.intersect(Rect::everything_left_of(row.right()));
        }
        // Outside of the list the song stays where it is.
        let inside = view.expand2(vec2(20.0, 40.0)).contains(at);
        let gap = gap_at(at.y.clamp(view.top(), view.bottom()), shown).filter(|_| inside);
        let before = gap.map(|gap| match songs.get(gap) {
            Some(song) => song.place,
            None => songs.last().map_or(0, |s| s.place + 1),
        });
        // Next to itself is no move.
        let own = songs.iter().position(|s| s.place == dragged.place);
        let moves = own.is_some_and(|own| gap.is_some_and(|gap| gap != own && gap != own + 1));
        if released {
            if let Some(before) = before.filter(|_| moves) {
                self.todo.push(Do::Edit(Edit::Move {
                    id: id.clone(),
                    from: dragged.place,
                    before,
                }));
            }
            self.dragged = None;
            return;
        }

        // Near the edges the list scrolls by itself, faster closer to the edge.
        const EDGE: f32 = 44.0;
        let up = (view.top() + EDGE - at.y).clamp(0.0, EDGE);
        let below = (at.y - view.bottom() + EDGE).clamp(0.0, EDGE);
        if inside && up != below {
            let speed = (up - below) / EDGE * 700.0;
            let step = speed * ui.input(|i| i.stable_dt).min(0.05);
            ui.scroll_with_delta_animation(vec2(0.0, step), egui::style::ScrollAnimation::none());
            ui.ctx().request_repaint();
        }

        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if let Some((_, row)) = shown.iter().find(|(i, _)| Some(*i) == own) {
            ui.painter()
                .rect_filled(*row, 16.0, Color32::from_black_alpha(90));
        }
        if let (Some(gap), true) = (gap, moves) {
            let above = shown.iter().find(|(i, _)| *i == gap).map(|(_, r)| r.top());
            let y = above.or(shown.last().map(|(_, r)| r.bottom() + 2.0));
            if let (Some(y), Some((_, row))) = (y, shown.first()) {
                let y = (y - 1.0).clamp(view.top() + 2.0, view.bottom() - 2.0);
                let line = [pos2(row.left() + 8.0, y), pos2(row.right() - 8.0, y)];
                ui.painter()
                    .line_segment(line, egui::Stroke::new(2.5, GREEN));
                ui.painter().circle_filled(line[0], 4.0, GREEN);
            }
        }
        // The title follows the mouse, above everything else.
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("dragged song"));
        let painter = ui.ctx().layer_painter(layer);
        let text = painter.layout_no_wrap(short(&dragged.title), bold(13.0), Color32::WHITE);
        let label = Rect::from_min_size(at + vec2(14.0, 8.0), text.size() + vec2(24.0, 14.0));
        painter.rect_filled(label, 12.0, Color32::from_rgb(34, 38, 44));
        painter.rect_stroke(
            label,
            12.0,
            egui::Stroke::new(1.0, Color32::from_white_alpha(70)),
            egui::StrokeKind::Inside,
        );
        painter.galley(label.min + vec2(12.0, 7.0), text, Color32::WHITE);
    }

    pub fn like(&self, uri: &str, on: bool) {
        // Shown at once. Taken back if Spotify refuses.
        let mut shared = self.shared.lock().unwrap();
        shared.saved.insert(uri.into(), Some(on));
        self.ask(Request::Save {
            uri: uri.into(),
            on,
        });
    }

    fn edit(&mut self, edit: Edit) {
        // Songs move at once on the screen. If Spotify refuses, the list loads again.
        let mut shared = self.shared.lock().unwrap();
        match &edit {
            Edit::Remove { id, song } => {
                if let Some(list) = shared.lists.get_mut(&Source::Playlist(id.clone())) {
                    list.remove(song);
                }
            }
            Edit::Move { id, from, before } => {
                if let Some(list) = shared.lists.get_mut(&Source::Playlist(id.clone())) {
                    list.shift(*from, *before);
                }
            }
            _ => {}
        }
        self.ask(Request::Edit(edit));
    }

    pub fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let mut done = None;
        let frame = egui::Frame::new()
            .fill(Color32::from_rgb(34, 38, 44))
            .stroke(egui::Stroke::new(1.0, Color32::from_white_alpha(50)))
            .corner_radius(22)
            .inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("manage"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(320.0);
                style(ui);
                let (heading, button, color) = match dialog {
                    Dialog::New { .. } => ("New playlist", "Create", GREEN),
                    Dialog::Rename { .. } => ("Rename playlist", "Save", GREEN),
                    Dialog::Delete(set) if set.owned => ("Delete playlist?", "Delete", RED),
                    Dialog::Delete(_) => ("Remove from library?", "Remove", RED),
                };
                ui.label(
                    RichText::new(heading)
                        .font(bold(19.0))
                        .color(Color32::WHITE),
                );
                ui.add_space(8.0);
                let mut ready = true;
                let mut entered = false;
                match dialog {
                    Dialog::New { name, .. } | Dialog::Rename { name, .. } => {
                        let edit = egui::TextEdit::singleline(name)
                            .hint_text("Name")
                            .char_limit(100)
                            .font(egui::FontId::proportional(16.0))
                            .margin(vec2(10.0, 8.0))
                            .desired_width(f32::INFINITY);
                        let response = ui.add(edit);
                        entered =
                            response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if std::mem::take(&mut self.dialog_opened) {
                            response.request_focus();
                        }
                        ready = !name.trim().is_empty();
                    }
                    Dialog::Delete(set) => {
                        ui.label(RichText::new(&set.title).size(15.0).color(Color32::WHITE));
                        let about = if set.owned {
                            "It goes away on all your devices."
                        } else {
                            "You can add it again in Spotify."
                        };
                        ui.label(RichText::new(about).color(SOFT));
                    }
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let text = RichText::new(button).strong().color(if color == GREEN {
                        Color32::BLACK
                    } else {
                        Color32::WHITE
                    });
                    let ok = egui::Button::new(text)
                        .fill(color)
                        .min_size(vec2(96.0, 32.0));
                    if ui.add_enabled(ready, ok).clicked() || (entered && ready) {
                        done = Some(true);
                    }
                    let cancel = egui::Button::new("Cancel").min_size(vec2(96.0, 32.0));
                    if ui.add(cancel).clicked() {
                        done = Some(false);
                    }
                });
            });
        if done.is_none() && modal.should_close() {
            done = Some(false);
        }
        let Some(yes) = done else { return };
        let Some(dialog) = self.dialog.take().filter(|_| yes) else {
            return;
        };
        match dialog {
            Dialog::New { name, song } => {
                let name = name.trim().into();
                self.edit(Edit::Create { name, song });
            }
            Dialog::Rename { id, name } => {
                let name = name.trim().into();
                self.edit(Edit::Rename { id, name });
            }
            Dialog::Delete(set) => {
                self.open
                    .retain(|o| !matches!(o, View::Set(s) if s.source == set.source));
                self.edit(Edit::Delete(set));
            }
        }
    }

    /// Such as "Added to Party", for a few seconds.
    pub fn notice(&self, ctx: &egui::Context) -> Option<String> {
        let mut shared = self.shared.lock().unwrap();
        let (text, since) = shared.notice.as_ref()?;
        let left = NOTICE.saturating_sub(Instant::now().duration_since(*since));
        if left.is_zero() {
            shared.notice = None;
            return None;
        }
        ctx.request_repaint_after(left);
        Some(text.clone())
    }
}

/// Look of the menus inside menus.
pub fn set_look(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.visuals.window_fill = Color32::from_rgb(34, 38, 44);
        style.visuals.window_stroke = egui::Stroke::new(1.0, Color32::from_white_alpha(45));
        style.visuals.menu_corner_radius = 14.into();
    });
}

/// Opens with a right click on the row, or a click on its dots.
fn menu(row: &Response, dots: Option<&Response>, mut content: impl FnMut(&mut Ui)) {
    let frame = || {
        egui::Frame::new()
            .fill(Color32::from_rgb(34, 38, 44))
            .stroke(egui::Stroke::new(1.0, Color32::from_white_alpha(45)))
            .corner_radius(14)
            .inner_margin(7)
    };
    let mut show = |popup: Popup<'_>| {
        popup.frame(frame()).show(|ui| {
            style(ui);
            // One line each, and wide enough for all texts, so nothing moves under the mouse.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.set_min_width(190.0);
            content(ui);
        });
    };
    // Its own ID, because the row can be the dots themselves.
    show(Popup::context_menu(row).id(row.id.with("right click")));
    if let Some(dots) = dots {
        show(Popup::menu(dots));
    }
}

fn style(ui: &mut Ui) {
    let style = ui.style_mut();
    style.spacing.button_padding = vec2(10.0, 6.0);
    style.spacing.item_spacing = vec2(6.0, 2.0);
    let widgets = &mut style.visuals.widgets;
    for state in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        state.corner_radius = 9.into();
        state.fg_stroke.color = Color32::WHITE;
    }
}

/// The gap between songs that is closest to this height: 0 is before the first song.
fn gap_at(y: f32, shown: &[(usize, Rect)]) -> Option<usize> {
    let below = shown.iter().find(|(_, row)| y < row.center().y);
    below.map(|(i, _)| *i).or(shown.last().map(|(i, _)| i + 1))
}

fn login(ui: &mut Ui, text: &str, todo: &mut Vec<Do>) {
    if ui.button(text).clicked() {
        todo.push(Do::Login);
    }
}

fn short(text: &str) -> String {
    const MOST: usize = 32;
    if text.chars().count() <= MOST {
        return text.into();
    }
    let start: String = text.chars().take(MOST - 1).collect();
    format!("{}…", start.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_gap() {
        // Songs 4 to 6 are on the screen, 50 points each.
        let row = |i: usize| {
            let top = (i - 4) as f32 * 50.0;
            (i, Rect::from_min_size(pos2(0.0, top), vec2(100.0, 50.0)))
        };
        let shown = [row(4), row(5), row(6)];
        let gaps = [0.0, 24.0, 26.0, 74.0, 76.0, 126.0, 500.0].map(|y| gap_at(y, &shown));
        assert_eq!(gaps, [4, 4, 5, 5, 6, 7, 7].map(Some));
        assert_eq!(gap_at(10.0, &[]), None);
    }
}
