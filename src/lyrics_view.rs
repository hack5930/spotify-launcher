//! Draws lyrics: big text, the sung line bright, moving by itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontFamily, FontId, Rect, RichText, Sense, pos2};

use crate::lyrics::{Lyrics, current};

const FONT: &str = "lyrics";
/// After the user scrolls, wait this long before following the song again.
const HANDS_OFF: Duration = Duration::from_secs(4);

pub enum Action {
    Seek(Duration),
    Retry,
}

#[derive(Default)]
pub struct LyricsView {
    uri: String,
    size: f32,
    scroll: f32,
    placed: bool,
    touched: Option<Instant>,
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT.into()))
}

/// Uses the Windows fonts, bold for lyrics and titles. Without them egui's font is used.
pub fn add_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut family = fonts.families[&FontFamily::Proportional].clone();
    let folder = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    if let Ok(bytes) = std::fs::read(format!(r"{folder}\Fonts\segoeuib.ttf")) {
        fonts
            .font_data
            .insert(FONT.into(), Arc::new(egui::FontData::from_owned(bytes)));
        family.insert(0, FONT.into());
    }
    fonts.families.insert(FontFamily::Name(FONT.into()), family);
    if let Ok(bytes) = std::fs::read(format!(r"{folder}\Fonts\segoeui.ttf")) {
        fonts
            .font_data
            .insert("plain".into(), Arc::new(egui::FontData::from_owned(bytes)));
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "plain".into());
        }
    }
    ctx.set_fonts(fonts);
}

impl LyricsView {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        size: f32,
        uri: &str,
        lyrics: &Lyrics,
        position: Duration,
    ) -> Option<Action> {
        if self.uri != uri || self.size != size {
            *self = Self {
                uri: uri.into(),
                size,
                ..Self::default()
            };
        }
        match lyrics {
            Lyrics::Loading => message(ui, area, "Loading lyrics..."),
            Lyrics::Instrumental => message(ui, area, "Instrumental"),
            Lyrics::Missing => message(ui, area, "No lyrics for this song"),
            Lyrics::Failed(why) => {
                message(ui, area, "Lyrics did not load");
                let spot = Rect::from_center_size(
                    area.center() + egui::vec2(0.0, 40.0),
                    egui::vec2(110.0, 28.0),
                );
                let button = ui
                    .put(spot, egui::Button::new("Try again"))
                    .on_hover_text(why);
                return button.clicked().then_some(Action::Retry);
            }
            Lyrics::Plain(lines) => {
                let text = lines.iter().map(|l| (None, l.as_str())).collect::<Vec<_>>();
                return self.lines(ui, area, &text, None);
            }
            Lyrics::Synced(lines) => {
                let text: Vec<_> = lines
                    .iter()
                    .map(|l| {
                        (
                            Some(l.at),
                            if l.text.is_empty() {
                                "• • •"
                            } else {
                                &l.text
                            },
                        )
                    })
                    .collect();
                return self.lines(ui, area, &text, Some(current(lines, position)));
            }
        }
        None
    }

    /// `now` is `None` for text without times, else the sung line, if any yet.
    fn lines(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        lines: &[(Option<Duration>, &str)],
        now: Option<Option<usize>>,
    ) -> Option<Action> {
        let font = bold(self.size);
        let space = self.size * 0.75;
        let painter = ui.painter().with_clip_rect(area);

        let mut top = 0.0;
        let placed: Vec<_> = lines
            .iter()
            .map(|(at, text)| {
                let galley = painter.layout(
                    text.to_string(),
                    font.clone(),
                    Color32::PLACEHOLDER,
                    area.width() - 24.0,
                );
                let y = top;
                top += galley.size().y.max(self.size * 0.6) + space;
                (*at, y, galley)
            })
            .collect();

        // Wheel scrolling wins for a few seconds.
        if ui.rect_contains_pointer(area) {
            let wheel = ui.input(|i| i.smooth_scroll_delta().y);
            if wheel != 0.0 {
                self.scroll -= wheel;
                self.touched = Some(Instant::now());
            }
        }
        let anchor = area.height() * 0.32;
        let first = -anchor * if now.is_some() { 1.0 } else { 0.25 };
        self.scroll = self.scroll.clamp(first, (top - anchor).max(first));

        let free = self.touched.is_some_and(|t| t.elapsed() < HANDS_OFF);
        if let Some(line) = now {
            let target = placed[line.unwrap_or(0)].1 - anchor;
            if !self.placed {
                self.scroll = target;
            } else if !free {
                let left = target - self.scroll;
                if left.abs() < 0.5 {
                    self.scroll = target;
                } else {
                    let dt = ui.input(|i| i.stable_dt).min(0.05);
                    self.scroll += left * (1.0 - (-7.0 * dt).exp());
                    ui.ctx().request_repaint();
                }
            }
        } else if !self.placed {
            self.scroll = first;
        }
        self.placed = true;

        let mut action = None;
        for (i, (at, y, galley)) in placed.into_iter().enumerate() {
            let rect = Rect::from_min_size(
                pos2(area.left() + 12.0, area.top() + y - self.scroll),
                galley.size(),
            );
            if !rect.intersects(area) {
                continue;
            }
            let id = ui.scope_id().with(("lyric", &self.uri, i));
            let sung = now.is_none_or(|n| n == Some(i));
            let glow = ui.ctx().animate_bool_with_time(id, sung, 0.35);
            let mut hovered = false;
            if let Some(at) = at {
                let spot = rect.expand(space * 0.4).intersect(area);
                let response = ui
                    .interact(spot, id, Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                hovered = response.hovered();
                if response.clicked() {
                    self.touched = None;
                    action = Some(Action::Seek(at));
                }
            }
            let distance = match now {
                Some(n) => i.abs_diff(n.unwrap_or(0)) as f32,
                None => 0.0,
            };
            let dim = if free || hovered {
                0.6
            } else {
                (0.42 - distance * 0.04).max(0.16)
            };
            let alpha = (dim + (1.0 - dim) * glow) * edge_fade(rect, area);
            painter.galley(rect.min, galley, Color32::WHITE.gamma_multiply(alpha));
        }
        action
    }
}

/// Lines get weaker near the top and bottom edge.
fn edge_fade(line: Rect, area: Rect) -> f32 {
    let edge = area.height() * 0.14;
    let y = line.center().y;
    ((y - area.top()).min(area.bottom() - y) / edge).clamp(0.0, 1.0)
}

fn message(ui: &mut egui::Ui, area: Rect, text: &str) {
    let text = RichText::new(text)
        .size(18.0)
        .color(Color32::from_white_alpha(150));
    ui.put(area, egui::Label::new(text).selectable(false));
}
