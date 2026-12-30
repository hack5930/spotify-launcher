//! The page of an artist: popular songs and records.

use eframe::egui::{self, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::{Launcher, SOFT, Tab, note, one_line};
use crate::api::{Artist, Cards, Group, Play, Request, Source};
use crate::draw;
use crate::pages::{View, keep, title};
use crate::search::heading;

impl Artist {
    pub fn uri(&self) -> String {
        format!("spotify:artist:{}", self.id)
    }
}

impl Launcher {
    /// Opens a page from the player card or a menu, which are there on every tab.
    pub fn show_view(&mut self, ctx: &egui::Context, view: View) {
        if self.full_screen {
            self.set_full_screen(ctx, false);
        }
        if matches!(self.tab, Tab::Lyrics | Tab::SoundCloud) {
            self.tab = Tab::Home;
        }
        if self.open.last() != Some(&view) {
            self.open.push(view);
        }
    }

    pub fn artist_page(&mut self, ui: &mut Ui, artist: &Artist) {
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        let songs = Source::Artist {
            id: artist.id.clone(),
            name: artist.name.clone(),
        };
        let groups = [
            ("Albums", Group::Albums),
            ("Singles and EPs", Group::Singles),
            ("Appears on", Group::AppearsOn),
        ]
        .map(|(name, group)| (name, Cards::By(artist.id.clone(), group)));

        let picture = artist.picture.clone().or_else(|| {
            let known = shared.portraits.entry(artist.id.clone());
            let known = known.or_insert_with(|| {
                self.ask(Request::Portrait(artist.id.clone()));
                None
            });
            known.clone()
        });
        self.need_songs(&mut shared, &songs);
        for (_, cards) in &groups {
            if !shared.cards.contains_key(cards) {
                self.need_cards(&mut shared, cards);
            }
        }

        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let width = ui.available_width() - 8.0;
        let (head, _) = ui.allocate_exact_size(vec2(width, 100.0), Sense::hover());
        let back = self.back_button(ui, pos2(head.left() + 17.0, head.center().y));
        let face = Rect::from_min_size(head.min + vec2(46.0, 2.0), Vec2::splat(96.0));
        self.round_picture(ui, face, picture.as_deref(), Some(&artist.name));
        let left = face.right() + 16.0;
        let room = head.right() - 66.0 - left;
        one_line(
            ui,
            "Artist",
            13.0,
            SOFT,
            pos2(left, head.top() + 24.0),
            room,
        );
        title(ui, &artist.name, 25.0, pos2(left, head.top() + 42.0), room);
        let mut action = None;
        if self.play_button(
            ui,
            "Play this artist",
            pos2(head.right() - 28.0, head.center().y),
        ) {
            action = Some(crate::pages::Action::Play(Play::Whole {
                uri: artist.uri(),
                song: None,
            }));
        }
        ui.add_space(8.0);

        let failed = shared.lists.get(&songs).is_some_and(|l| l.failed)
            || groups
                .iter()
                .any(|(_, c)| shared.cards.get(c).is_some_and(|l| l.failed));
        let mut retry = false;
        let mut needed = Vec::new();
        ui.push_id(("artist", &artist.id), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("artist", &artist.id))
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if failed {
                        retry = ui.button("Try again").clicked();
                        ui.add_space(8.0);
                    }
                    let list = &shared.lists[&songs];
                    let count = list.songs.len();
                    if count > 0 {
                        let all = ui.scope_id().with("all popular songs");
                        let open = ui.data(|d| d.get_temp(all)).unwrap_or(false);
                        let place = heading(ui, "Popular");
                        let most = if open { 10 } else { 5 };
                        keep(&mut action, self.brief_songs(ui, &shared, &songs, most));
                        if count > 5 {
                            let place = Rect::from_min_size(
                                pos2(place.right() - 92.0, place.top() + 1.0),
                                vec2(92.0, 28.0),
                            );
                            let word = if open { "Show less" } else { "See more" };
                            if draw::pill(ui, &self.glass, word, place, None, true) {
                                ui.data_mut(|d| d.insert_temp(all, !open));
                            }
                        }
                    }
                    for (name, cards) in &groups {
                        let picked = self.card_shelf(ui, name, &shared, cards, &mut needed);
                        keep(&mut action, picked);
                    }
                    let lists = groups.iter().filter_map(|(_, c)| shared.cards.get(c));
                    if list.loading || lists.clone().any(|l| l.loading && l.cards.is_empty()) {
                        note(ui, "Loading...");
                    } else if !failed && count == 0 && lists.clone().all(|l| l.cards.is_empty()) {
                        note(ui, "Nothing here");
                    }
                    ui.add_space(8.0);
                });
        });
        for cards in needed {
            self.need_cards(&mut shared, &cards);
        }
        if retry {
            if let Some(list) = shared.lists.get_mut(&songs) {
                list.failed = false;
            }
            for (_, cards) in &groups {
                if shared.cards.get(cards).is_some_and(|l| l.failed) {
                    shared.cards.remove(cards);
                }
            }
        }
        drop(shared);
        if back {
            self.open.pop();
        }
        self.act(action);
    }
}
