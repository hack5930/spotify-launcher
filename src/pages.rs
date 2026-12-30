//! Home, Library, and the page of one playlist or album.

use std::collections::HashSet;
use std::sync::MutexGuard;

use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::{Launcher, ROW, SOFT, note, one_line, queue_around, song_row};
use crate::api::{Artist, Kind, Play, Request, Set, Shared, Song, Source};
use crate::draw::{self, GREEN};
use crate::glass::Look;
use crate::lyrics_view::bold;
use crate::manage::{Dialog, Do, Dragged, Here};

pub const GAP: f32 = 12.0;
/// Text below the cover of a card.
const CARD_TEXT: f32 = 46.0;

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Filter {
    #[default]
    All,
    Playlists,
    Albums,
}

/// A page on top of a tab.
#[derive(Clone, Debug, PartialEq)]
pub enum View {
    Set(Set),
    Artist(Artist),
}

/// What a click on a page asks for. Done after the page is drawn.
#[derive(Debug)]
pub enum Action {
    Open(View),
    Play(Play),
    Login,
}

pub fn liked_songs() -> Set {
    Set {
        source: Source::Liked,
        uri: None,
        title: "Liked Songs".into(),
        about: "Playlist • You".into(),
        cover: None,
        owned: false,
        editable: false,
        by: Vec::new(),
        detail: String::new(),
    }
}

impl Launcher {
    pub fn act(&mut self, action: Option<Action>) {
        match action {
            Some(Action::Open(view)) => self.open.push(view),
            Some(Action::Play(what)) => self.play(what),
            Some(Action::Login) => self.ask(Request::Login),
            None => {}
        }
    }

    /// Asks for the first or next page when it is time.
    pub fn need_songs(&self, shared: &mut Shared, source: &Source) {
        let list = shared.lists.entry(source.clone()).or_default();
        if list.can_load() {
            list.loading = true;
            self.ask(Request::MoreSongs(source.clone()));
        }
    }

    pub fn need_sets(&self, shared: &mut Shared, kind: Kind) {
        let shelf = shared.shelves.entry(kind).or_default();
        if shelf.can_load() {
            shelf.loading = true;
            self.ask(Request::MoreSets(kind));
        }
    }

    pub fn home(&mut self, ui: &mut Ui) {
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        for kind in [Kind::Playlists, Kind::Albums] {
            if shared.shelves.get(&kind).is_none_or(|s| s.sets.is_empty()) {
                self.need_sets(&mut shared, kind);
            }
        }
        if !shared.old_login {
            for source in [Source::Recent, Source::Top] {
                self.need_songs(&mut shared, &source);
            }
        }

        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("home")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.add_space(4.0);
                let hello = RichText::new(greeting(hour()))
                    .font(bold(24.0))
                    .color(Color32::WHITE);
                ui.add(egui::Label::new(hello).selectable(false));
                ui.add_space(10.0);
                if shared.old_login {
                    keep(&mut action, self.login_note(ui));
                }
                keep(&mut action, self.tiles(ui, &shared));
                for (title, source) in [
                    ("Recently played", Source::Recent),
                    ("Your top songs this month", Source::Top),
                ] {
                    keep(&mut action, self.song_shelf(ui, title, &shared, &source));
                }
                for (title, kind) in [
                    ("Your playlists", Kind::Playlists),
                    ("Your albums", Kind::Albums),
                ] {
                    keep(&mut action, self.set_shelf(ui, title, &shared, kind));
                }
                ui.add_space(8.0);
            });
        drop(shared);
        self.act(action);
    }

    fn login_note(&self, ui: &mut Ui) -> Option<Action> {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
        self.glass.draw(ui.painter(), rect, Look::panel(18.0));
        let text = "Log in once more to see playlists and recent songs";
        let at = pos2(rect.left() + 16.0, rect.center().y - 9.0);
        one_line(ui, text, 13.0, Color32::WHITE, at, rect.width() - 130.0);
        let place = Rect::from_min_max(
            pos2(rect.right() - 98.0, rect.top() + 11.0),
            pos2(rect.right() - 12.0, rect.bottom() - 11.0),
        );
        let green = Color32::from_rgb(24, 170, 78);
        let clicked = draw::pill(ui, &self.glass, "Log in again", place, Some(green), true);
        ui.add_space(GAP);
        clicked.then_some(Action::Login)
    }

    /// Two columns of quick links, Liked Songs first.
    fn tiles(&mut self, ui: &mut Ui, shared: &Shared) -> Option<Action> {
        let sets = |kind| shared.shelves.get(&kind).map_or(&[][..], |s| &s.sets);
        let mut quick = vec![liked_songs()];
        quick.extend(sets(Kind::Playlists).iter().take(5).cloned());
        let room = 6 - quick.len();
        quick.extend(sets(Kind::Albums).iter().take(room).cloned());

        let width = (ui.available_width() - 8.0 - 8.0) / 2.0;
        let mut action = None;
        for pair in quick.chunks(2) {
            let (row, _) = ui.allocate_exact_size(vec2(width * 2.0 + 8.0, 50.0), Sense::hover());
            for (i, set) in pair.iter().enumerate() {
                let left = row.left() + i as f32 * (width + 8.0);
                let rect = Rect::from_min_size(pos2(left, row.top()), vec2(width, 50.0));
                let id = ui.scope_id().with(("tile", &set.source));
                let response = ui.interact(rect, id, Sense::click());
                name(&response, &format!("Open {}", set.title));
                let lit = response.hovered() || response.has_focus();
                ui.painter().rect_filled(
                    rect,
                    12.0,
                    Color32::from_white_alpha(if lit { 46 } else { 22 }),
                );
                let cover = Rect::from_min_size(rect.min, Vec2::splat(50.0));
                self.set_cover(ui, cover, set, 12.0);
                let at = pos2(cover.right() + 10.0, rect.center().y - 9.0);
                one_line(
                    ui,
                    &set.title,
                    13.5,
                    Color32::WHITE,
                    at,
                    rect.right() - at.x - 8.0,
                );
                self.set_menu(shared, &response, None, set);
                if response.clicked() {
                    action = Some(Action::Open(View::Set(set.clone())));
                }
            }
            ui.add_space(8.0);
        }
        action
    }

    pub fn song_shelf(
        &mut self,
        ui: &mut Ui,
        title: &str,
        shared: &Shared,
        source: &Source,
    ) -> Option<Action> {
        let list = shared.lists.get(source)?;
        if list.songs.is_empty() {
            return None;
        }
        let picked = self.shelf(ui, title, list.songs.len(), |this, ui, rect, i| {
            let song = &list.songs[i];
            let now = this.playing.as_ref().is_some_and(|p| p.is(&song.uri));
            let label = format!("Play {}, {}", song.title, song.artist);
            let response = card_base(ui, rect, (title, i), &label);
            let about = (song.kept.as_str(), song.title.as_str());
            let to = (&song.by[..], song.album.as_ref());
            this.song_menu(shared, &response, None, about, to, None);
            this.cover(ui, card_cover(rect), song.cover.as_deref(), 12.0);
            card_text(ui, rect, &song.title, &song.artist, now);
            response.clicked()
        })?;
        let (uris, position) = queue_around(&list.songs, picked);
        Some(Action::Play(Play::Songs { uris, position }))
    }

    fn set_shelf(
        &mut self,
        ui: &mut Ui,
        title: &str,
        shared: &Shared,
        kind: Kind,
    ) -> Option<Action> {
        let sets = &shared.shelves.get(&kind)?.sets;
        if sets.is_empty() {
            return None;
        }
        let picked = self.shelf(ui, title, sets.len(), |this, ui, rect, i| {
            this.set_card(ui, shared, rect, &sets[i], (title, i))
        })?;
        Some(Action::Open(View::Set(sets[picked].clone())))
    }

    /// One row of cards, with arrows to move it. Returns the clicked card.
    pub fn shelf(
        &mut self,
        ui: &mut Ui,
        title: &str,
        count: usize,
        mut card: impl FnMut(&mut Self, &mut Ui, Rect, usize) -> bool,
    ) -> Option<usize> {
        const SHOWN: usize = 4;
        ui.add_space(14.0);
        let width = ui.available_width() - 8.0;
        let (head, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
        let font = bold(17.0);
        ui.painter().text(
            head.left_center(),
            Align2::LEFT_CENTER,
            title,
            font,
            Color32::WHITE,
        );

        let id = ui.scope_id().with(("shelf", title));
        let last = count.saturating_sub(SHOWN);
        let mut first = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0).min(last);
        if last > 0 {
            for (i, (word, dir)) in [("Back in", -1.0), ("More in", 1.0)]
                .into_iter()
                .enumerate()
            {
                let at = pos2(head.right() - 46.0 + 32.0 * i as f32, head.center().y);
                let on = if dir < 0.0 { first > 0 } else { first < last };
                let label = format!("{word} {title}");
                if draw::button(ui, &self.glass, &label, at, 13.0, on, |p, c, col| {
                    draw::chevron(p, c, col, dir)
                }) {
                    first = if dir < 0.0 {
                        first.saturating_sub(SHOWN)
                    } else {
                        (first + SHOWN).min(last)
                    };
                }
            }
            ui.data_mut(|d| d.insert_temp(id, first));
        }
        ui.add_space(4.0);

        let size = card_size(width, SHOWN);
        let (row, _) = ui.allocate_exact_size(vec2(width, size.y), Sense::hover());
        let moved = ui
            .ctx()
            .animate_value_with_time(id.with("moved"), first as f32, 0.3);
        let clip = ui.clip_rect();
        ui.set_clip_rect(clip.intersect(row.expand2(vec2(2.0, 4.0))));
        let mut picked = None;
        for i in 0..count {
            let x = row.left() + (i as f32 - moved) * (size.x + GAP);
            let rect = Rect::from_min_size(pos2(x, row.top()), size);
            // Cards out of view are not drawn, so their covers are not loaded either.
            if ui.is_rect_visible(rect) && card(self, ui, rect, i) {
                picked = Some(i);
            }
        }
        ui.set_clip_rect(clip);
        picked
    }

    pub fn library(&mut self, ui: &mut Ui) {
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        let mut action = None;

        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
        let mut left = bar.left();
        for (filter, title, width) in [
            (Filter::All, "All", 54.0),
            (Filter::Playlists, "Playlists", 88.0),
            (Filter::Albums, "Albums", 78.0),
        ] {
            let place = Rect::from_min_size(pos2(left, bar.top()), vec2(width, 30.0));
            left += width + 8.0;
            let color = (self.filter == filter).then_some(Color32::from_rgb(24, 170, 78));
            if draw::pill(ui, &self.glass, title, place, color, true) {
                self.filter = filter;
            }
        }
        if !shared.cannot_edit {
            let place =
                Rect::from_min_size(pos2(bar.right() - 128.0, bar.top()), vec2(120.0, 30.0));
            if draw::pill(ui, &self.glass, "New playlist", place, None, true) {
                self.todo.push(Do::Ask(Dialog::New {
                    name: String::new(),
                    song: None,
                }));
            }
        }
        ui.add_space(GAP);
        if shared.old_login && self.filter != Filter::Albums {
            keep(&mut action, self.login_note(ui));
        }

        let kinds: &[Kind] = match self.filter {
            Filter::All => &[Kind::Playlists, Kind::Albums],
            Filter::Playlists => &[Kind::Playlists],
            Filter::Albums => &[Kind::Albums],
        };
        let mut sets = Vec::new();
        if self.filter != Filter::Albums {
            sets.push(liked_songs());
        }
        for kind in kinds {
            if let Some(shelf) = shared.shelves.get(kind) {
                sets.extend(shelf.sets.iter().cloned());
            }
        }

        let salt = ("library", self.filter as u8);
        let (picked, near_end) = self.grid(ui, salt, sets.len(), |this, ui, rect, i| {
            this.set_card(ui, &shared, rect, &sets[i], ("library", i))
        });
        if let Some(i) = picked {
            action = Some(Action::Open(View::Set(sets[i].clone())));
        }
        // One kind after the other, so the order does not jump.
        if near_end {
            let next = kinds
                .iter()
                .find(|k| shared.shelves.get(k).is_none_or(|s| !s.done && !s.failed));
            if let Some(kind) = next {
                self.need_sets(&mut shared, *kind);
            }
        }
        self.retry_sets(ui, &mut shared, kinds);
        drop(shared);
        self.act(action);
    }

    /// Cards in rows, only drawn when in view. Gives the clicked card, and whether the end is near.
    pub fn grid(
        &mut self,
        ui: &mut Ui,
        salt: impl std::hash::Hash + std::fmt::Debug,
        count: usize,
        mut card: impl FnMut(&mut Self, &mut Ui, Rect, usize) -> bool,
    ) -> (Option<usize>, bool) {
        const COLUMNS: usize = 4;
        let width = ui.available_width() - 8.0;
        let size = card_size(width, COLUMNS);
        let rows = count.div_ceil(COLUMNS);
        let mut near_end = rows == 0;
        let mut picked = None;
        egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink(false)
            .show_rows(ui, size.y + GAP, rows, |ui, shown| {
                near_end |= shown.end + 1 >= rows;
                for row in shown {
                    let (line, _) =
                        ui.allocate_exact_size(vec2(width, size.y + GAP), Sense::hover());
                    for i in (row * COLUMNS..count).take(COLUMNS) {
                        let x = line.left() + (i % COLUMNS) as f32 * (size.x + GAP);
                        let rect = Rect::from_min_size(pos2(x, line.top()), size);
                        if card(self, ui, rect, i) {
                            picked = Some(i);
                        }
                    }
                }
            });
        (picked, near_end)
    }

    fn retry_sets(&self, ui: &mut Ui, shared: &mut MutexGuard<'_, Shared>, kinds: &[Kind]) {
        let failed: HashSet<_> = kinds
            .iter()
            .filter(|k| shared.shelves.get(k).is_some_and(|s| s.failed))
            .copied()
            .collect();
        if failed.is_empty() {
            return;
        }
        let area = ui.max_rect();
        let place = Rect::from_center_size(
            pos2(area.center().x, area.bottom() - 20.0),
            vec2(120.0, 32.0),
        );
        if draw::pill(ui, &self.glass, "Try again", place, None, true) {
            for kind in failed {
                if let Some(shelf) = shared.shelves.get_mut(&kind) {
                    shelf.failed = false;
                }
                self.need_sets(shared, kind);
            }
        }
    }

    /// The page of one playlist or album.
    pub fn set_page(&mut self, ui: &mut Ui, set: &Set) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let width = ui.available_width() - 8.0;
        let (head, _) = ui.allocate_exact_size(vec2(width, 84.0), Sense::hover());
        if self.back_button(ui, pos2(head.left() + 17.0, head.center().y)) {
            self.open.pop();
        }
        let cover = Rect::from_min_size(head.min + vec2(46.0, 2.0), Vec2::splat(80.0));
        self.set_cover(ui, cover, set, 14.0);
        let left = cover.right() + 14.0;
        let room = head.right() - 106.0 - left;
        // It may have a new name since it was opened.
        let holder = self.shared.clone();
        let mut fresh = set.clone();
        {
            let shared = holder.lock().unwrap();
            if let Some(found) = shared.playlists().find(|s| s.source == set.source) {
                fresh = found.clone();
            }
            if set.uri.is_some() {
                let at = pos2(head.right() - 76.0, head.center().y);
                let id = ui.scope_id().with("set dots");
                let dots = draw::dots(ui, id, at, "More", false);
                self.set_menu(&shared, &dots, Some(&dots), &fresh);
            }
        }
        let set = &fresh;
        title(ui, &set.title, 20.0, pos2(left, head.top() + 16.0), room);
        let at = pos2(left, head.top() + 46.0);
        if set.by.is_empty() {
            one_line(ui, &set.about, 13.0, SOFT, at, room);
        } else {
            let id = ui.scope_id().with("artists of the album");
            if let Some(artist) = draw::artist_links(ui, id, &set.by, 13.0, at, room) {
                self.open.push(View::Artist(artist));
            }
            one_line(ui, &set.detail, 12.0, SOFT, at + vec2(0.0, 18.0), room);
        }

        let play_at = pos2(head.right() - 28.0, head.center().y);
        if self.play_button(ui, "Play all", play_at) {
            let first = self.shared.lock().unwrap();
            let songs = first.lists.get(&set.source).map_or(&[][..], |l| &l.songs);
            let what = match &set.uri {
                Some(uri) => Some(Play::Whole {
                    uri: uri.clone(),
                    song: None,
                }),
                None if songs.is_empty() => None,
                None => {
                    let (uris, position) = queue_around(songs, 0);
                    Some(Play::Songs { uris, position })
                }
            };
            drop(first);
            if let Some(what) = what {
                self.play(what);
            }
        }
        ui.add_space(8.0);
        self.song_list(ui, &set.source, set.uri.as_deref(), set.cover.as_deref());
    }

    pub fn back_button(&self, ui: &mut Ui, at: egui::Pos2) -> bool {
        draw::button(ui, &self.glass, "Back", at, 16.0, true, |p, c, col| {
            draw::chevron(p, c, col, -1.0)
        })
    }

    /// The round green one.
    pub fn play_button(&self, ui: &mut Ui, label: &str, at: egui::Pos2) -> bool {
        let rect = Rect::from_center_size(at, Vec2::splat(48.0));
        let response = ui.interact(rect, ui.scope_id().with(label), Sense::click());
        name(&response, label);
        let glow = if response.hovered() || response.has_focus() {
            0.8
        } else {
            0.0
        };
        self.glass
            .draw(ui.painter(), rect.expand(glow), Look::coloured(GREEN, glow));
        draw::play_pause(ui.painter(), at, Color32::BLACK, false);
        response.on_hover_text(label).clicked()
    }

    /// The first songs of a list, for pages that show other things too.
    pub fn brief_songs(
        &mut self,
        ui: &mut Ui,
        shared: &Shared,
        source: &Source,
        most: usize,
    ) -> Option<Action> {
        let songs = &shared.lists.get(source)?.songs;
        let mut action = None;
        for (i, song) in songs.iter().enumerate().take(most) {
            let now = self.playing.as_ref().is_some_and(|p| p.is(&song.uri));
            let image = song.thumb.as_deref().and_then(|url| self.images.get(url));
            let hit = song_row(ui, song, now, image.map(|(id, _)| id), false);
            if hit.play {
                if matches!(source, Source::Search(_)) {
                    self.remember_song(song);
                }
                action = Some(Action::Play(from_song(source, songs, i, None)));
            }
            if let Some(artist) = hit.artist {
                action = Some(Action::Open(View::Artist(artist)));
            }
            let about = (song.kept.as_str(), song.title.as_str());
            let to = (&song.by[..], song.album.as_ref());
            self.song_menu(shared, &hit.row, Some(&hit.dots), about, to, None);
        }
        action
    }

    /// `whole` is the playlist or album, so Next goes on past the loaded songs.
    /// `cover` is for songs of an album, which come without images.
    pub fn song_list(
        &mut self,
        ui: &mut Ui,
        source: &Source,
        whole: Option<&str>,
        cover: Option<&str>,
    ) {
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        shared.lists.entry(source.clone()).or_default();
        let view = &*shared;
        let list = &view.lists[source];
        let editable = view
            .playlists()
            .any(|s| s.source == *source && s.editable && !view.cannot_edit);
        let mut retry = false;
        let count = list.songs.len();
        let extra = usize::from(!list.done);
        let mut picked: Option<Play> = None;
        let mut artist = None;
        let mut near_end = count == 0;
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical()
            .id_salt(source)
            .auto_shrink(false)
            .show_rows(ui, ROW, count + extra, |ui, rows| {
                near_end |= rows.end + 5 >= count;
                let mut shown = Vec::new();
                for i in rows {
                    let Some(song) = list.songs.get(i) else {
                        if list.failed {
                            retry |= ui.button("Try again").clicked();
                        } else {
                            note(ui, "Loading...");
                        }
                        continue;
                    };
                    let now = self.playing.as_ref().is_some_and(|p| p.is(&song.uri));
                    let image = song.thumb.as_deref().or(cover);
                    let image = image.and_then(|url| self.images.get(url));
                    let hit = song_row(ui, song, now, image.map(|(id, _)| id), editable);
                    shown.push((i, hit.row.rect));
                    if hit.artist.is_some() {
                        artist = hit.artist;
                    }
                    if hit.row.drag_started_by(egui::PointerButton::Primary) {
                        self.dragged = Some(Dragged {
                            source: source.clone(),
                            place: song.place,
                            title: song.title.clone(),
                        });
                    }
                    if hit.play {
                        if matches!(source, Source::Search(_)) {
                            self.remember_song(song);
                        }
                        picked = Some(from_song(source, &list.songs, i, whole));
                    }
                    let here = match source {
                        Source::Playlist(id) if editable => Some(Here {
                            id,
                            songs: &list.songs,
                            at: i,
                            busy: list.loading,
                        }),
                        _ => None,
                    };
                    let about = (song.kept.as_str(), song.title.as_str());
                    let to = (&song.by[..], song.album.as_ref());
                    self.song_menu(view, &hit.row, Some(&hit.dots), about, to, here);
                }
                self.drag_song(ui, source, &list.songs, &shown);
            });
        if count == 0 && list.done {
            note(ui, "No songs here");
        }
        if retry && let Some(list) = shared.lists.get_mut(source) {
            list.failed = false;
        }
        if near_end {
            self.need_songs(&mut shared, source);
        }
        drop(shared);
        if let Some(what) = picked {
            self.play(what);
        }
        if let Some(artist) = artist {
            self.open.push(View::Artist(artist));
        }
    }

    pub fn set_card(
        &mut self,
        ui: &mut Ui,
        shared: &Shared,
        rect: Rect,
        set: &Set,
        id: (&str, usize),
    ) -> bool {
        let response = card_base(ui, rect, id, &format!("Open {}", set.title));
        self.set_cover(ui, card_cover(rect), set, 12.0);
        card_text(ui, rect, &set.title, &set.about, false);
        self.set_menu(shared, &response, None, set);
        response.clicked()
    }

    fn set_cover(&mut self, ui: &Ui, rect: Rect, set: &Set, radius: f32) {
        if set.source == Source::Liked {
            draw::heart_cover(ui.painter(), rect, radius);
        } else {
            self.cover(ui, rect, set.cover.as_deref(), radius);
        }
    }

    pub fn cover(&mut self, ui: &Ui, rect: Rect, url: Option<&str>, radius: f32) {
        match url.and_then(|url| self.images.get(url)) {
            Some((id, _)) => egui::Image::new((id, rect.size()))
                .corner_radius(radius as u8)
                .paint_at(ui, rect),
            None => {
                let color = Color32::from_white_alpha(20);
                ui.painter().rect_filled(rect, radius, color);
            }
        }
    }
}

fn from_song(source: &Source, songs: &[Song], picked: usize, whole: Option<&str>) -> Play {
    // Only the song itself, as in the Spotify app. After it, Spotify goes on with similar songs.
    // The other results are often just copies of the same song.
    if matches!(source, Source::Search(_)) {
        return Play::Songs {
            uris: vec![songs[picked].uri.clone()],
            position: 0,
        };
    }
    match whole {
        Some(uri) => Play::Whole {
            uri: uri.into(),
            song: Some(songs[picked].uri.clone()),
        },
        None => {
            let (uris, position) = queue_around(songs, picked);
            Play::Songs { uris, position }
        }
    }
}

pub fn keep(action: &mut Option<Action>, new: Option<Action>) {
    if new.is_some() {
        *action = new;
    }
}

fn card_size(width: f32, columns: usize) -> Vec2 {
    let side = (width - GAP * (columns as f32 - 1.0)) / columns as f32;
    vec2(side, side + CARD_TEXT)
}

pub fn card_cover(card: Rect) -> Rect {
    Rect::from_min_size(card.min, Vec2::splat(card.width())).shrink(5.0)
}

/// Click area and hover light of a card.
pub fn card_base(ui: &mut Ui, rect: Rect, id: (&str, usize), label: &str) -> egui::Response {
    let response = ui.interact(rect, ui.scope_id().with(("card", id)), Sense::click());
    name(&response, label);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, 16.0, Color32::from_white_alpha(30));
    }
    response
}

pub fn card_text(ui: &Ui, rect: Rect, title: &str, about: &str, now: bool) {
    let top = card_cover(rect).bottom();
    let (left, width) = (rect.left() + 7.0, rect.width() - 14.0);
    let color = if now { GREEN } else { Color32::WHITE };
    one_line(ui, title, 13.0, color, pos2(left, top + 5.0), width);
    one_line(ui, about, 11.5, SOFT, pos2(left, top + 23.0), width);
}

pub fn title(ui: &Ui, text: &str, size: f32, at: egui::Pos2, width: f32) {
    let font: FontId = bold(size);
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, Color32::WHITE);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(at, galley, Color32::WHITE);
}

fn name(response: &egui::Response, text: &str) {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
}

fn hour() -> u16 {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wHour
}

fn greeting(hour: u16) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greets_by_the_hour() {
        assert_eq!(greeting(5), "Good morning");
        assert_eq!(greeting(12), "Good afternoon");
        assert_eq!(greeting(2), "Good evening");
    }

    #[test]
    fn search_plays_only_the_picked_song() {
        let songs = ["a", "b", "c"].map(|uri| Song {
            uri: uri.into(),
            playable: true,
            ..Default::default()
        });
        let play = |source| from_song(&source, &songs, 1, None);
        let expect = |uris: &[&str], position| Play::Songs {
            uris: uris.iter().map(|u| u.to_string()).collect(),
            position,
        };
        assert_eq!(play(Source::Search("x".into())), expect(&["b"], 0));
        assert_eq!(play(Source::Liked), expect(&["a", "b", "c"], 1));
    }

    #[test]
    fn cards_fill_the_row() {
        let size = card_size(480.0, 4);
        assert!((size.x * 4.0 + GAP * 3.0 - 480.0).abs() < 0.01);
    }
}
