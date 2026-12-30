//! The Search tab: the box, recent searches, and the results.

use eframe::egui::{self, Color32, Rect, Sense, Ui, Vec2, pos2, vec2};
use serde_json::{Value, json};

use super::{Launcher, ROW, SOFT, load_text, note, one_line, save_text};
use crate::api::{Artist, Card, Cards, Find, Play, Request, Set, Shared, Song, Source, Top};
use crate::draw;
use crate::glass::Look;
use crate::pages::{Action, GAP, View, card_base, card_cover, card_text, keep, title};

const MOST_RECENT: usize = 20;
const FILE: &str = "recent_searches";

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Show {
    #[default]
    All,
    Songs,
    Artists,
    Albums,
    Playlists,
}

/// Something that was picked from the results before.
#[derive(Clone, Debug, PartialEq)]
pub struct Recent {
    uri: String,
    title: String,
    about: String,
    cover: Option<String>,
    by: Vec<Artist>,
}

impl Recent {
    fn song(song: &Song) -> Self {
        Self {
            uri: song.uri.clone(),
            title: song.title.clone(),
            about: format!("Song • {}", song.artist),
            cover: song.cover.clone().or(song.thumb.clone()),
            by: Vec::new(),
        }
    }

    fn view(view: &View) -> Option<Self> {
        Some(match view {
            View::Artist(artist) => Self {
                uri: artist.uri(),
                title: artist.name.clone(),
                about: "Artist".into(),
                cover: artist.picture.clone(),
                by: Vec::new(),
            },
            View::Set(set) => Self {
                uri: set.uri.clone()?,
                title: set.title.clone(),
                about: set.about.clone(),
                cover: set.cover.clone(),
                by: set.by.clone(),
            },
        })
    }

    fn is_artist(&self) -> bool {
        self.uri.starts_with("spotify:artist:")
    }

    fn action(&self) -> Option<Action> {
        let mut parts = self.uri.split(':').skip(1);
        let (kind, id) = (parts.next()?, parts.next()?.to_string());
        let source = match kind {
            "track" => {
                return Some(Action::Play(Play::Songs {
                    uris: vec![self.uri.clone()],
                    position: 0,
                }));
            }
            "artist" => {
                return Some(Action::Open(View::Artist(Artist {
                    id,
                    name: self.title.clone(),
                    picture: self.cover.clone(),
                })));
            }
            "album" => Source::Album(id),
            "playlist" => Source::Playlist(id),
            _ => return None,
        };
        Some(Action::Open(View::Set(Set {
            source,
            uri: Some(self.uri.clone()),
            title: self.title.clone(),
            about: self.about.clone(),
            cover: self.cover.clone(),
            owned: false,
            editable: false,
            by: self.by.clone(),
            detail: String::new(),
        })))
    }

    fn write(&self) -> Value {
        let by = self.by.iter().map(|a| json!([a.id, a.name]));
        json!({ "uri": self.uri, "title": self.title, "about": self.about, "cover": self.cover,
            "by": by.collect::<Vec<_>>() })
    }

    fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(str::to_string);
        let by = value["by"].as_array().into_iter().flatten();
        let artist = |v: &Value| {
            Some(Artist {
                id: v[0].as_str()?.into(),
                name: v[1].as_str()?.into(),
                picture: None,
            })
        };
        Some(Self {
            uri: text("uri")?,
            title: text("title")?,
            about: text("about")?,
            cover: text("cover"),
            by: by.filter_map(artist).collect(),
        })
    }
}

pub fn load_recent() -> Vec<Recent> {
    let text = load_text(FILE).unwrap_or_default();
    let saved: Value = serde_json::from_str(&text).unwrap_or_default();
    let all = saved.as_array().into_iter().flatten();
    all.filter_map(Recent::read).collect()
}

/// The newest first, and each one once.
fn put_first(recent: &mut Vec<Recent>, new: Recent) {
    recent.retain(|r| r.uri != new.uri);
    recent.insert(0, new);
    recent.truncate(MOST_RECENT);
}

impl Launcher {
    fn save_recent(&self) {
        let all: Vec<_> = self.recent.iter().map(Recent::write).collect();
        save_text(FILE, &Value::from(all).to_string());
    }

    pub fn forget_recent(&mut self) {
        self.recent.clear();
        self.save_recent();
    }

    pub fn remember_song(&mut self, song: &Song) {
        put_first(&mut self.recent, Recent::song(song));
        self.save_recent();
    }

    fn remember(&mut self, action: &Option<Action>) {
        if let Some(Action::Open(view)) = action
            && let Some(new) = Recent::view(view)
        {
            put_first(&mut self.recent, new);
            self.save_recent();
        }
    }

    /// What is below the search box.
    pub fn search_page(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if self.query.is_empty() {
            self.recent_page(ui);
            return;
        }
        self.chips(ui);
        let query = self.query.clone();
        let (ready, failed) = {
            let mut shared = self.shared.lock().unwrap();
            let find = shared.finds.entry(query.clone()).or_insert_with(|| {
                self.ask(Request::Search(query.clone()));
                Find {
                    loading: true,
                    ..Default::default()
                }
            });
            (find.ready, find.failed)
        };
        if failed {
            ui.add_space(GAP);
            if ui.button("Try again").clicked() {
                self.shared.lock().unwrap().finds.remove(&query);
            }
            return;
        }
        if !ready {
            note(ui, "Searching...");
            return;
        }
        let cards = match self.show {
            Show::All => return self.overview(ui, &query),
            Show::Songs => return self.song_list(ui, &Source::Search(query), None, None),
            Show::Artists => Cards::Artists(query),
            Show::Albums => Cards::Albums(query),
            Show::Playlists => Cards::Playlists(query),
        };
        let action = self.card_page(ui, &cards);
        self.remember(&action);
        self.act(action);
    }

    fn chips(&mut self, ui: &mut Ui) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let mut left = bar.left();
        for (show, name, width) in [
            (Show::All, "All", 50.0),
            (Show::Songs, "Songs", 70.0),
            (Show::Artists, "Artists", 76.0),
            (Show::Albums, "Albums", 78.0),
            (Show::Playlists, "Playlists", 88.0),
        ] {
            let place = Rect::from_min_size(pos2(left, bar.top()), vec2(width, 30.0));
            left += width + 8.0;
            let color = (self.show == show).then_some(Color32::from_rgb(24, 170, 78));
            if draw::pill(ui, &self.glass, name, place, color, true) {
                self.show = show;
            }
        }
        ui.add_space(GAP);
    }

    /// Top result, a few songs, and a row of each kind.
    fn overview(&mut self, ui: &mut Ui, query: &str) {
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        let mut needed = Vec::new();
        let mut action = None;
        let mut nothing = true;
        ui.push_id(("results", query), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("results", query))
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if let Some(top) = shared.finds.get(query).and_then(|f| f.top.as_ref()) {
                        nothing = false;
                        heading(ui, "Top result");
                        keep(&mut action, self.top_result(ui, &shared, top));
                    }
                    let source = Source::Search(query.into());
                    if shared
                        .lists
                        .get(&source)
                        .is_some_and(|l| !l.songs.is_empty())
                    {
                        nothing = false;
                        ui.add_space(14.0);
                        heading(ui, "Songs");
                        keep(&mut action, self.brief_songs(ui, &shared, &source, 4));
                    }
                    for (name, cards) in [
                        ("Artists", Cards::Artists(query.into())),
                        ("Albums", Cards::Albums(query.into())),
                        ("Playlists", Cards::Playlists(query.into())),
                    ] {
                        nothing &= shared.cards.get(&cards).is_none_or(|l| l.cards.is_empty());
                        let picked = self.card_shelf(ui, name, &shared, &cards, &mut needed);
                        keep(&mut action, picked);
                    }
                    if nothing {
                        note(ui, &format!("Nothing found for \"{query}\""));
                    }
                    ui.add_space(8.0);
                });
        });
        for cards in needed {
            self.need_cards(&mut shared, &cards);
        }
        drop(shared);
        self.remember(&action);
        self.act(action);
    }

    fn top_result(&mut self, ui: &mut Ui, shared: &Shared, top: &Top) -> Option<Action> {
        let new = match top {
            Top::Song(song) => Recent::song(song),
            Top::Card(Card::Artist(artist)) => Recent::view(&View::Artist(artist.clone()))?,
            Top::Card(Card::Set(set)) => Recent::view(&View::Set(set.clone()))?,
        };
        let size = vec2(ui.available_width() - 8.0, 100.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &new.title));
        self.glass.draw(ui.painter(), rect, Look::panel(18.0));
        if response.hovered() || response.has_focus() {
            ui.painter()
                .rect_filled(rect, 18.0, Color32::from_white_alpha(18));
        }
        let picture = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(80.0));
        let radius = if new.is_artist() { 40.0 } else { 12.0 };
        self.cover(ui, picture, new.cover.as_deref(), radius);
        let left = picture.right() + 16.0;
        let room = rect.right() - 80.0 - left;
        title(ui, &new.title, 21.0, pos2(left, rect.top() + 24.0), room);
        let at = pos2(left, rect.top() + 54.0);
        one_line(ui, &new.about, 13.0, SOFT, at, room);
        let at = pos2(rect.right() - 38.0, rect.center().y);
        let play = self.play_button(ui, "Play the top result", at);
        match top {
            Top::Song(song) => {
                let about = (song.kept.as_str(), song.title.as_str());
                let to = (&song.by[..], song.album.as_ref());
                self.song_menu(shared, &response, None, about, to, None);
                if song.playable && (play || response.clicked()) {
                    self.remember_song(song);
                    return new.action();
                }
                return None;
            }
            Top::Card(Card::Set(set)) => self.set_menu(shared, &response, None, set),
            Top::Card(Card::Artist(_)) => {}
        }
        if play {
            return Some(Action::Play(Play::Whole {
                uri: new.uri,
                song: None,
            }));
        }
        if !response.clicked() {
            return None;
        }
        Some(Action::Open(match top {
            Top::Card(Card::Set(set)) => View::Set(set.clone()),
            Top::Card(Card::Artist(artist)) => View::Artist(artist.clone()),
            Top::Song(_) => return None,
        }))
    }

    fn recent_page(&mut self, ui: &mut Ui) {
        if self.recent.is_empty() {
            note(ui, "Search for songs, artists, albums and playlists");
            return;
        }
        let head = heading(ui, "Recent searches");
        let place = Rect::from_min_size(
            pos2(head.right() - 78.0, head.top() - 2.0),
            vec2(78.0, 28.0),
        );
        if draw::pill(ui, &self.glass, "Clear all", place, None, true) {
            self.forget_recent();
            return;
        }
        let recent = self.recent.clone();
        let mut picked = None;
        let mut gone = None;
        egui::ScrollArea::vertical()
            .id_salt("recent searches")
            .auto_shrink(false)
            .show_rows(ui, ROW, recent.len(), |ui, rows| {
                for i in rows {
                    let one = &recent[i];
                    let size = vec2(ui.available_width() - 8.0, ROW);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let id = ui.scope_id().with(("recent", &one.uri));
                    let response = ui.interact(rect, id, Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &one.title)
                    });
                    if response.has_focus() || ui.rect_contains_pointer(rect) {
                        ui.painter()
                            .rect_filled(rect, 16.0, Color32::from_white_alpha(26));
                    }
                    let picture =
                        Rect::from_min_size(rect.min + vec2(6.0, 6.0), Vec2::splat(ROW - 12.0));
                    let radius = if one.is_artist() { 20.0 } else { 9.0 };
                    self.cover(ui, picture, one.cover.as_deref(), radius);
                    let at = pos2(picture.right() + 12.0, rect.top() + 8.0);
                    let room = rect.right() - 44.0 - at.x;
                    one_line(ui, &one.title, 15.0, Color32::WHITE, at, room);
                    one_line(ui, &one.about, 12.0, SOFT, at + vec2(0.0, 20.0), room);
                    let at = pos2(rect.right() - 20.0, rect.center().y);
                    if draw::cross(ui, id.with("remove"), at, "Remove from recent searches") {
                        gone = Some(i);
                    } else if response.clicked() {
                        picked = Some(i);
                    }
                }
            });
        if let Some(i) = gone {
            self.recent.remove(i);
            self.save_recent();
        } else if let Some(i) = picked {
            let action = recent[i].action();
            put_first(&mut self.recent, recent[i].clone());
            self.save_recent();
            self.act(action);
        }
    }

    pub fn need_cards(&self, shared: &mut Shared, cards: &Cards) {
        let list = shared.cards.entry(cards.clone()).or_default();
        if list.can_load() {
            list.loading = true;
            self.ask(Request::MoreCards(cards.clone()));
        }
    }

    /// A row of cards. Asks for more when its end comes near.
    pub fn card_shelf(
        &mut self,
        ui: &mut Ui,
        name: &str,
        shared: &Shared,
        cards: &Cards,
        needed: &mut Vec<Cards>,
    ) -> Option<Action> {
        let list = &shared.cards.get(cards)?.cards;
        if list.is_empty() {
            return None;
        }
        let mut last = 0;
        let picked = self.shelf(ui, name, list.len(), |this, ui, rect, i| {
            last = last.max(i);
            this.card(ui, shared, rect, &list[i], (name, i))
        });
        if last + 4 >= list.len() {
            needed.push(cards.clone());
        }
        Some(open(&list[picked?]))
    }

    /// All cards of one kind, in a grid that loads on while scrolling.
    fn card_page(&mut self, ui: &mut Ui, cards: &Cards) -> Option<Action> {
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        shared.cards.entry(cards.clone()).or_default();
        let view = &*shared;
        let list = &view.cards[cards];
        let (failed, empty) = (list.failed, list.cards.is_empty() && list.done);
        if empty {
            note(ui, "Nothing found");
            return None;
        }
        if failed && ui.button("Try again").clicked() {
            shared.cards.get_mut(cards)?.failed = false;
            return None;
        }
        let (picked, near_end) = self.grid(ui, cards, list.cards.len(), |this, ui, rect, i| {
            this.card(ui, view, rect, &list.cards[i], ("grid", i))
        });
        let action = picked.map(|i| open(&list.cards[i]));
        if near_end {
            self.need_cards(&mut shared, cards);
        }
        action
    }

    fn card(
        &mut self,
        ui: &mut Ui,
        shared: &Shared,
        rect: Rect,
        card: &Card,
        id: (&str, usize),
    ) -> bool {
        match card {
            Card::Set(set) => self.set_card(ui, shared, rect, set, id),
            Card::Artist(artist) => self.artist_card(ui, rect, artist, "Artist", id),
        }
    }

    pub fn artist_card(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        artist: &Artist,
        about: &str,
        id: (&str, usize),
    ) -> bool {
        let response = card_base(ui, rect, id, &format!("Open {}", artist.name));
        let picture = card_cover(rect);
        let radius = picture.width() / 2.0;
        self.cover(ui, picture, artist.picture.as_deref(), radius);
        card_text(ui, rect, &artist.name, about, false);
        response.clicked()
    }
}

fn open(card: &Card) -> Action {
    Action::Open(match card {
        Card::Set(set) => View::Set(set.clone()),
        Card::Artist(artist) => View::Artist(artist.clone()),
    })
}

pub fn heading(ui: &mut Ui, text: &str) -> Rect {
    let size = vec2(ui.available_width() - 8.0, 30.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    title(ui, text, 17.0, rect.min + vec2(0.0, 2.0), rect.width());
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recent(uri: &str) -> Recent {
        Recent {
            uri: uri.into(),
            title: "T \"x\"".into(),
            about: "A".into(),
            cover: None,
            by: vec![Artist {
                id: "i".into(),
                name: "N".into(),
                picture: None,
            }],
        }
    }

    #[test]
    fn recent_searches_come_back() {
        let one = recent("spotify:album:a");
        let text = one.write().to_string();
        let back = Recent::read(&serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(back, one);
        assert!(Recent::read(&Value::Null).is_none());
        assert!(matches!(
            back.action(),
            Some(Action::Open(View::Set(s))) if s.source == Source::Album("a".into())
        ));
        assert!(matches!(
            recent("spotify:artist:a").action(),
            Some(Action::Open(View::Artist(a))) if a.id == "a"
        ));
        let song = recent("spotify:track:a").action();
        assert!(matches!(song, Some(Action::Play(_))));
        assert!(recent("junk").action().is_none());
    }

    #[test]
    fn newest_search_is_first() {
        let mut all = Vec::new();
        for i in 0..30 {
            put_first(&mut all, recent(&i.to_string()));
        }
        put_first(&mut all, recent("25"));
        assert_eq!((all.len(), all[0].uri.as_str()), (MOST_RECENT, "25"));
        assert_eq!(all.iter().filter(|r| r.uri == "25").count(), 1);
    }
}
