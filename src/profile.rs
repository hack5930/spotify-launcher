//! The profile page: who is logged in, their favourites, and Discord.

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::{Launcher, SOFT, Tab, note, one_line, save_text};
use crate::api::{Profile, Request, Source};
use crate::discord::{self, Status};
use crate::draw::{self, GREEN};
use crate::glass::Look;
use crate::lyrics_view::bold;
use crate::pages::{GAP, card_base, card_cover, card_text, title};

const NEW_ID: &str = "https://discord.com/developers/applications";
const BUTTON: Color32 = Color32::from_rgb(24, 170, 78);

impl Launcher {
    /// Loads the profile once. The round button needs the picture too.
    fn need_profile(&self) -> Option<Profile> {
        let mut shared = self.shared.lock().unwrap();
        let page = &mut shared.profile;
        if page.data.is_none() && !page.loading && !page.failed {
            page.loading = true;
            self.ask(Request::Profile);
        }
        page.data.clone()
    }

    /// The round picture in the top bar.
    pub fn profile_button(&mut self, ui: &mut Ui, place: Rect) {
        let profile = self.need_profile();
        let response = ui.interact(place, ui.scope_id().with("profile"), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Profile"));
        self.glass.draw(ui.painter(), place, Look::panel(1000.0));
        self.portrait(ui, place.shrink(3.0), profile.as_ref());
        if self.tab == Tab::Profile || response.hovered() || response.has_focus() {
            let ring = egui::Stroke::new(2.0, GREEN);
            ui.painter()
                .circle_stroke(place.center(), place.width() / 2.0 - 1.0, ring);
        }
        if response.on_hover_text("Profile").clicked() {
            self.tab = Tab::Profile;
            self.open = None;
        }
    }

    /// The picture, or the first letter of the name.
    fn portrait(&mut self, ui: &Ui, rect: Rect, profile: Option<&Profile>) {
        let picture = profile.and_then(|p| p.picture.as_deref());
        if let Some((id, _)) = picture.and_then(|url| self.images.get(url)) {
            egui::Image::new((id, rect.size()))
                .corner_radius((rect.width() / 2.0) as u8)
                .paint_at(ui, rect);
            return;
        }
        ui.painter().circle_filled(
            rect.center(),
            rect.width() / 2.0,
            Color32::from_white_alpha(28),
        );
        let letter = profile.and_then(|p| p.name.chars().next());
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            letter.map_or("?".into(), |c| c.to_uppercase().to_string()),
            bold(rect.height() * 0.42),
            Color32::WHITE,
        );
    }

    pub fn profile_page(&mut self, ui: &mut Ui) {
        let profile = self.need_profile();
        let (failed, old_login) = {
            let shared = self.shared.lock().unwrap();
            (shared.profile.failed, shared.old_login)
        };
        if !old_login {
            let holder = self.shared.clone();
            self.need_songs(&mut holder.lock().unwrap(), &Source::TopYear);
        }
        egui::ScrollArea::vertical()
            .id_salt("profile")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                self.profile_head(ui, profile.as_ref());
                if profile.is_none() {
                    if failed {
                        ui.add_space(GAP);
                        if ui.button("Try again").clicked() {
                            self.shared.lock().unwrap().profile.failed = false;
                        }
                    } else {
                        note(ui, "Loading...");
                    }
                    ui.add_space(GAP);
                }
                self.discord_card(ui);
                if let Some(profile) = &profile {
                    self.artist_shelf(ui, profile);
                }
                self.year_shelf(ui);
                ui.add_space(8.0);
            });
    }

    fn profile_head(&mut self, ui: &mut Ui, profile: Option<&Profile>) {
        let width = ui.available_width() - 8.0;
        let (head, _) = ui.allocate_exact_size(vec2(width, 100.0), Sense::hover());
        let picture = Rect::from_min_size(head.min + vec2(4.0, 6.0), Vec2::splat(84.0));
        self.portrait(ui, picture, profile);
        let left = picture.right() + 16.0;
        let room = head.right() - left;
        let name = profile.map_or("Your profile", |p| &p.name);
        title(ui, name, 22.0, pos2(left, head.top() + 8.0), room);
        if let Some(profile) = profile {
            let at = pos2(left, head.top() + 36.0);
            one_line(ui, &profile.about(), 12.5, SOFT, at, room);
        }
        let top = head.top() + 60.0;
        let mut left = left;
        if let Some(link) = profile.and_then(|p| p.link.as_deref()) {
            let place = Rect::from_min_size(pos2(left, top), vec2(126.0, 30.0));
            if draw::pill(ui, &self.glass, "Open in Spotify", place, None, true) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(link));
            }
            left = place.right() + 8.0;
        }
        let place = Rect::from_min_size(pos2(left, top), vec2(80.0, 30.0));
        if draw::pill(ui, &self.glass, "Log out", place, None, true) {
            self.log_out();
        }
        ui.add_space(6.0);
    }

    fn discord_card(&mut self, ui: &mut Ui) {
        let setup = self.discord.id.is_none();
        let height = if setup { 108.0 } else { 58.0 };
        let width = ui.available_width() - 8.0;
        let (card, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        self.glass.draw(ui.painter(), card, Look::panel(18.0));
        let left = card.left() + 16.0;
        let line = |y: f32| pos2(left, card.top() + y);
        let room = card.width() - 32.0;
        if setup {
            title(ui, "Show songs on Discord", 14.5, line(10.0), room);
            let text = "One time: make an application on Discord and paste its Application ID";
            one_line(ui, text, 12.0, SOFT, line(32.0), room);
            let button = Rect::from_min_size(
                pos2(card.right() - 146.0, card.top() + 60.0),
                vec2(132.0, 34.0),
            );
            if draw::pill(ui, &self.glass, "Get an ID", button, None, true) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(NEW_ID));
            }
            let field = Rect::from_min_max(line(60.0), pos2(button.left() - 10.0, button.bottom()));
            ui.painter()
                .rect_filled(field, 17.0, Color32::from_white_alpha(24));
            let edit = egui::TextEdit::singleline(&mut self.discord_typed)
                .hint_text("Application ID")
                .font(FontId::proportional(14.0))
                .frame(egui::Frame::NONE)
                .align(egui::Align2::LEFT_CENTER)
                .desired_width(f32::INFINITY);
            // A child, so the rest of the page keeps its place.
            let inside = egui::UiBuilder::new().max_rect(field.shrink2(vec2(14.0, 6.0)));
            ui.new_child(inside).add(edit);
            let typed = self.discord_typed.trim().to_string();
            if discord::is_id(&typed) {
                self.discord_typed.clear();
                self.set_discord(Some(typed), true);
            }
            return;
        }

        let on = self.discord.on;
        let status = self.discord.status();
        let text = match &status {
            Status::Off => "Your songs are not shown".into(),
            Status::Connecting => "Connecting...".into(),
            Status::NoDiscord => "Waiting for the Discord app on this PC".into(),
            Status::WrongId => "Discord does not know this Application ID. Change it".into(),
            Status::On(user) => format!("Shown on the profile of {user} while a song plays"),
            Status::Failed(why) => format!("Discord says: {why}"),
        };
        let switch = Rect::from_min_size(
            pos2(card.right() - 68.0, card.top() + 13.0),
            vec2(54.0, 32.0),
        );
        let change =
            Rect::from_min_size(pos2(switch.left() - 98.0, switch.top()), vec2(90.0, 32.0));
        let room = change.left() - left - 10.0;
        title(ui, "Show songs on Discord", 14.5, line(9.0), room);
        one_line(ui, &text, 12.0, SOFT, line(31.0), room);
        if draw::pill(ui, &self.glass, "Change ID", change, None, true) {
            self.set_discord(None, false);
        }
        let name = if on { "On" } else { "Off" };
        if draw::pill(ui, &self.glass, name, switch, on.then_some(BUTTON), true) {
            self.set_discord(self.discord.id.clone(), !on);
        }
    }

    fn set_discord(&mut self, id: Option<String>, on: bool) {
        save_text("discord_id", id.as_deref().unwrap_or(""));
        save_text("discord_on", if on { "1" } else { "0" });
        self.discord.set(id, on);
    }

    fn artist_shelf(&mut self, ui: &mut Ui, profile: &Profile) {
        let artists = &profile.artists;
        if artists.is_empty() {
            return;
        }
        let heading = "Your top artists this month";
        let picked = self.shelf(ui, heading, artists.len(), |this, ui, rect, i| {
            let artist = &artists[i];
            let label = format!("Search songs of {}", artist.name);
            let clicked = card_base(ui, rect, (heading, i), &label);
            let picture = card_cover(rect);
            this.cover(
                ui,
                picture,
                artist.picture.as_deref(),
                picture.width() / 2.0,
            );
            card_text(ui, rect, &artist.name, &format!("Number {}", i + 1), false);
            clicked.clicked()
        });
        if let Some(i) = picked {
            self.typed = artists[i].name.clone();
            self.query = self.typed.clone();
            self.typed_at = None;
            self.tab = Tab::Search;
        }
    }

    fn year_shelf(&mut self, ui: &mut Ui) {
        let holder = self.shared.clone();
        let shared = holder.lock().unwrap();
        let action = self.song_shelf(ui, "Your top songs this year", &shared, &Source::TopYear);
        drop(shared);
        self.act(action);
    }
}
