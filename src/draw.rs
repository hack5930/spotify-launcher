//! Small drawing helpers.

use std::time::Duration;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};

use crate::api::Artist;
use crate::glass::{Glass, Look};
use crate::lyrics_view::bold;

pub const GREEN: Color32 = Color32::from_rgb(30, 215, 96);

pub fn clock(time: Duration) -> String {
    let s = time.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// Moves smoothly from 0 (idle) over 0.6 (pointer above) to 1.4 (pressed).
fn press_glow(ui: &egui::Ui, response: &egui::Response, enabled: bool) -> f32 {
    let goal = match (
        enabled,
        response.is_pointer_button_down_on(),
        response.hovered(),
    ) {
        (false, ..) => 0.0,
        (_, true, _) => 1.4,
        (_, _, true) => 0.6,
        _ => 0.0,
    };
    ui.ctx()
        .animate_value_with_time(response.id.with("glow"), goal, 0.12)
}

/// Capsule button with text. Without a colour it is plain glass.
pub fn pill(
    ui: &mut egui::Ui,
    glass: &Glass,
    name: &str,
    rect: Rect,
    color: Option<Color32>,
    enabled: bool,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(name), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let glow = press_glow(ui, &response, enabled);
    let look = match color {
        Some(color) => Look::coloured(color, glow),
        None => Look {
            glow,
            ..Look::panel(1000.0)
        },
    };
    glass.draw(ui.painter(), rect.expand(glow), look);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            rect.height() / 2.0,
            Stroke::new(1.5, GREEN),
            egui::StrokeKind::Outside,
        );
    }
    let mut job = egui::text::LayoutJob::simple_singleline(name.into(), bold(13.0), Color32::WHITE);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 20.0);
    let galley = ui.painter().layout_job(job);
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, Color32::WHITE);
    response.on_hover_text(name).clicked()
}

/// Slider from 0 to 100 with a glass thumb. egui does the work, only the look is ours.
pub fn slider(ui: &mut egui::Ui, glass: &Glass, name: &str, rect: Rect, percent: &mut f32) -> bool {
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().slider_width = rect.width();
            let visuals = ui.visuals_mut();
            visuals.selection.bg_fill = Color32::TRANSPARENT;
            let w = &mut visuals.widgets;
            for state in [
                &mut w.inactive,
                &mut w.hovered,
                &mut w.active,
                &mut w.noninteractive,
            ] {
                state.bg_fill = Color32::TRANSPARENT;
                state.weak_bg_fill = Color32::TRANSPARENT;
                state.bg_stroke = Stroke::NONE;
                state.fg_stroke = Stroke::NONE;
            }
            let slider = egui::Slider::new(percent, 0.0..=100.0)
                .step_by(1.0)
                .show_value(false);
            ui.put(rect, slider)
        })
        .inner
        .on_hover_text(name);
    let glow = press_glow(ui, &response, true);
    let half = 11.0;
    let y = rect.center().y;
    let x = egui::lerp(rect.left() + half..=rect.right() - half, *percent / 100.0);
    let rail = Rect::from_min_max(pos2(rect.left(), y - 2.5), pos2(rect.right(), y + 2.5));
    let done = Rect::from_min_max(rail.min, pos2(x, rail.max.y));
    ui.painter()
        .rect_filled(rail, 2.5, Color32::from_white_alpha(50));
    ui.painter()
        .rect_filled(done, 2.5, Color32::from_white_alpha(230));
    let focus = if response.has_focus() { 0.4 } else { 0.0 };
    let size = vec2(half * 2.0 + 5.0 * glow, 15.0 + 4.0 * glow);
    let look = Look {
        strength: 0.62 - 0.35 * glow.min(1.0),
        shadow: true,
        ..Look::control(glow * 0.5 + focus)
    };
    glass.draw(ui.painter(), Rect::from_center_size(pos2(x, y), size), look);
    response.changed()
}

/// Notches the mouse wheel turned while the pointer is in `zone`. Up is positive.
pub fn wheel(ui: &egui::Ui, zone: Rect) -> f32 {
    if !ui.rect_contains_pointer(zone) {
        return 0.0;
    }
    ui.input(|i| {
        let turned = i.events.iter().map(|event| match event {
            egui::Event::MouseWheel { unit, delta, .. } => match unit {
                // Touchpads count in points. About 50 feel like one notch.
                egui::MouseWheelUnit::Point => delta.y / 50.0,
                _ => delta.y,
            },
            _ => 0.0,
        });
        turned.sum()
    })
}

/// Click or slide on a time bar. `held` keeps the song and the place while the button is down.
/// Gives the place (0 to 1) on release, but not if another song started meanwhile.
pub fn scrub(
    response: &egui::Response,
    bar: Rect,
    uri: &str,
    held: &mut Option<(String, f32)>,
) -> Option<f32> {
    let released = response.clicked() || response.drag_stopped();
    if released || response.is_pointer_button_down_on() {
        let (_, part) = held.get_or_insert_with(|| (uri.into(), 0.0));
        if let Some(at) = response.interact_pointer_pos() {
            *part = ((at.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
        }
        if !released {
            return None;
        }
    }
    let (song, part) = held.take()?;
    (released && song == uri).then_some(part)
}

/// A water drop, filled more when the glass is more tinted.
pub fn drop(p: &egui::Painter, c: Pos2, color: Color32, level: f32) {
    let mut points = vec![c + vec2(0.0, -8.0)];
    for i in 0..=16 {
        let a = -0.35 + i as f32 / 16.0 * (std::f32::consts::PI + 0.7);
        points.push(c + vec2(0.0, 1.8) + 5.2 * Vec2::angled(a));
    }
    p.add(egui::Shape::convex_polygon(
        points,
        color.gamma_multiply(level * 0.9),
        Stroke::new(1.4, color),
    ));
}

/// Button of the window frame. The close button turns red under the pointer.
pub fn frame_button(
    ui: &mut egui::Ui,
    glass: &Glass,
    name: &str,
    center: Pos2,
    red: bool,
    icon: impl FnOnce(&egui::Painter, Pos2, Stroke),
) -> bool {
    let rect = Rect::from_center_size(center, vec2(30.0, 24.0));
    let response = ui.interact(rect, ui.scope_id().with(name), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let glow = press_glow(ui, &response, true);
    if glow > 0.01 || response.has_focus() {
        let look = if red {
            Look {
                strength: 0.8 * glow.min(1.0) + 0.1,
                shadow: false,
                ..Look::coloured(Color32::from_rgb(226, 48, 44), glow)
            }
        } else {
            Look::control(glow)
        };
        glass.draw(ui.painter(), rect, look);
    }
    let color = Color32::from_white_alpha(if glow > 0.3 { 255 } else { 200 });
    icon(ui.painter(), center, Stroke::new(1.6, color));
    response.on_hover_text(name).clicked()
}

/// The four bars of the app icon.
pub fn logo(p: &egui::Painter, c: Pos2) {
    for (i, height) in [14.0, 10.5, 7.0, 3.5].into_iter().enumerate() {
        let at = c + vec2(-6.0 + 4.0 * i as f32, 0.0);
        p.rect_filled(Rect::from_center_size(at, vec2(2.7, height)), 1.3, GREEN);
    }
}

/// Arrow head, left for -1 and right for 1.
pub fn chevron(p: &egui::Painter, c: Pos2, color: Color32, dir: f32) {
    let tip = c + vec2(2.8 * dir, 0.0);
    let stroke = Stroke::new(2.0, color);
    p.line_segment([tip, tip + vec2(-5.0 * dir, -5.0)], stroke);
    p.line_segment([tip, tip + vec2(-5.0 * dir, 5.0)], stroke);
}

/// Cover of Liked Songs: a white heart on violet.
pub fn heart_cover(p: &egui::Painter, rect: Rect, radius: f32) {
    p.rect_filled(rect, radius, Color32::from_rgb(98, 72, 214));
    let s = rect.width() * 0.021;
    let c = rect.center() + vec2(0.0, 1.0 * s);
    for side in [-1.0, 1.0] {
        p.circle_filled(c + vec2(4.6 * side, -3.2) * s, 5.6 * s, Color32::WHITE);
    }
    let body = vec![
        c + vec2(-9.4, -0.3) * s,
        c + vec2(0.0, -6.0) * s,
        c + vec2(9.4, -0.3) * s,
        c + vec2(0.0, 9.8) * s,
    ];
    p.add(egui::Shape::convex_polygon(
        body,
        Color32::WHITE,
        Stroke::NONE,
    ));
}

/// Three dots that open a menu.
pub fn dots(
    ui: &mut egui::Ui,
    id: egui::Id,
    center: Pos2,
    name: &str,
    lit: bool,
) -> egui::Response {
    let response = ui.interact(
        Rect::from_center_size(center, Vec2::splat(28.0)),
        id,
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let on = response.hovered() || response.has_focus();
    if on {
        ui.painter()
            .circle_filled(center, 13.0, Color32::from_white_alpha(36));
    }
    let color = Color32::from_white_alpha(if on || lit { 235 } else { 90 });
    for x in [-5.0, 0.0, 5.0] {
        ui.painter()
            .circle_filled(center + vec2(x, 0.0), 1.7, color);
    }
    response
}

/// Small cross that removes or clears something.
pub fn cross(ui: &mut egui::Ui, id: egui::Id, center: Pos2, name: &str) -> bool {
    let rect = Rect::from_center_size(center, Vec2::splat(26.0));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let on = response.hovered() || response.has_focus();
    if on {
        ui.painter()
            .circle_filled(center, 12.0, Color32::from_white_alpha(36));
    }
    let stroke = Stroke::new(1.8, Color32::from_white_alpha(if on { 235 } else { 150 }));
    for d in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
        ui.painter().line_segment([center - d, center + d], stroke);
    }
    response.on_hover_text(name).clicked()
}

/// Names with commas between them. Each name opens its artist. Returns the clicked one.
pub fn artist_links(
    ui: &mut egui::Ui,
    id: egui::Id,
    artists: &[Artist],
    size: f32,
    at: Pos2,
    width: f32,
) -> Option<Artist> {
    let soft = Color32::from_rgba_premultiplied(178, 178, 178, 178);
    let line = |ui: &egui::Ui, text: String, x: f32, line: Stroke| {
        let color = if line.is_empty() {
            soft
        } else {
            Color32::WHITE
        };
        let font = egui::FontId::proportional(size);
        let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
        job.sections[0].format.underline = line;
        job.wrap = egui::text::TextWrapping::truncate_at_width((at.x + width - x).max(0.0));
        ui.painter().layout_job(job)
    };
    let mut clicked = None;
    let mut x = at.x;
    for (i, artist) in artists.iter().enumerate() {
        // No room for even a letter.
        if x + size > at.x + width {
            break;
        }
        let place = pos2(x, at.y);
        let mut text = line(ui, artist.name.clone(), x, Stroke::NONE);
        let rect = Rect::from_min_size(place, text.size());
        let response = ui
            .interact(rect, id.with(("artist", i)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &artist.name));
        if response.hovered() || response.has_focus() {
            text = line(ui, artist.name.clone(), x, Stroke::new(1.0, Color32::WHITE));
        }
        ui.painter().galley(place, text, soft);
        x = rect.right();
        if i + 1 < artists.len() {
            let comma = line(ui, ", ".into(), x, Stroke::NONE);
            let wide = comma.size().x;
            ui.painter().galley(pos2(x, at.y), comma, soft);
            x += wide;
        }
        if response.clicked() {
            clicked = Some(artist.clone());
        }
    }
    clicked
}

/// Heart for Liked Songs: an outline, or filled when the song is in there.
pub fn heart(p: &egui::Painter, c: Pos2, color: Color32, full: bool) {
    // Points close to the two tips would make the outline draw spikes there.
    let points: Vec<_> = (0..40)
        .filter(|i| i % 20 == 0 || (4..=16).contains(&(i % 20)))
        .map(|i| {
            let a = i as f32 / 40.0 * std::f32::consts::TAU;
            let x = 16.0 * a.sin().powi(3);
            let y =
                13.0 * a.cos() - 5.0 * (2.0 * a).cos() - 2.0 * (3.0 * a).cos() - (4.0 * a).cos();
            c + vec2(x, -y - 1.5) * 0.46
        })
        .collect();
    if full {
        // Triangles from the middle, because a heart is not convex.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(c, color);
        for point in &points {
            mesh.colored_vertex(*point, color);
        }
        let count = points.len() as u32;
        for i in 0..count {
            mesh.add_triangle(0, i + 1, (i + 1) % count + 1);
        }
        p.add(mesh);
    }
    p.add(egui::Shape::closed_line(points, Stroke::new(1.6, color)));
}

/// Magnifying glass.
pub fn lens(p: &egui::Painter, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.8, color);
    p.circle_stroke(c - vec2(1.5, 1.5), 5.5, stroke);
    p.line_segment([c + vec2(2.6, 2.6), c + vec2(7.0, 7.0)], stroke);
}

/// Round button with a drawn icon.
pub fn button(
    ui: &mut egui::Ui,
    glass: &Glass,
    name: &str,
    center: Pos2,
    radius: f32,
    enabled: bool,
    icon: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> bool {
    toggle_button(ui, glass, name, center, radius, enabled, false, icon)
}

/// The same button, highlighted in green when `active`.
#[allow(clippy::too_many_arguments)]
pub fn toggle_button(
    ui: &mut egui::Ui,
    glass: &Glass,
    name: &str,
    center: Pos2,
    radius: f32,
    enabled: bool,
    active: bool,
    icon: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let response = ui.interact(rect, ui.scope_id().with(name), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let glow = press_glow(ui, &response, enabled);
    // Glass swells a little under the pointer.
    let rect = rect.expand(1.5 * glow);
    let lit = active && enabled;
    let look = if lit {
        Look {
            tint: GREEN,
            strength: 0.28,
            ..Look::control(glow)
        }
    } else {
        Look::control(glow)
    };
    glass.draw(ui.painter(), rect, look);
    if response.has_focus() {
        ui.painter()
            .circle_stroke(center, radius, Stroke::new(2.0, GREEN));
    } else if lit {
        ui.painter().circle_stroke(
            center,
            radius + 1.5 * glow,
            Stroke::new(1.5, GREEN.gamma_multiply(0.85)),
        );
    }
    let color = match (enabled, lit) {
        (false, _) => Color32::from_white_alpha(70),
        (true, true) => GREEN,
        (true, false) => Color32::WHITE,
    };
    icon(ui.painter(), center, color);
    response.on_hover_text(name).clicked()
}

fn triangle(p: &egui::Painter, c: Pos2, size: f32, dir: f32, color: Color32) {
    let points = vec![
        c + vec2(-size * 0.8 * dir, -size),
        c + vec2(size * dir, 0.0),
        c + vec2(-size * 0.8 * dir, size),
    ];
    p.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

pub fn skip(p: &egui::Painter, c: Pos2, color: Color32, dir: f32) {
    triangle(p, c - vec2(1.5 * dir, 0.0), 6.5, dir, color);
    p.rect_filled(
        Rect::from_center_size(c + vec2(6.5 * dir, 0.0), vec2(2.5, 13.0)),
        1.0,
        color,
    );
}

pub fn play_pause(p: &egui::Painter, c: Pos2, color: Color32, playing: bool) {
    if playing {
        for x in [-5.0, 5.0] {
            p.rect_filled(
                Rect::from_center_size(c + vec2(x, 0.0), vec2(5.0, 18.0)),
                1.5,
                color,
            );
        }
    } else {
        triangle(p, c + vec2(1.0, 0.0), 10.0, 1.0, color);
    }
}

pub fn speaker(p: &egui::Painter, c: Pos2, color: Color32, silent: bool) {
    p.rect_filled(
        Rect::from_center_size(c + vec2(-5.5, 0.0), vec2(4.0, 6.0)),
        0.5,
        color,
    );
    let cone = vec![
        c + vec2(-4.5, -3.0),
        c + vec2(0.5, -7.0),
        c + vec2(0.5, 7.0),
        c + vec2(-4.5, 3.0),
    ];
    p.add(egui::Shape::convex_polygon(cone, color, Stroke::NONE));
    let stroke = Stroke::new(1.5, color);
    if silent {
        p.line_segment([c + vec2(3.5, -3.0), c + vec2(8.5, 3.0)], stroke);
        p.line_segment([c + vec2(3.5, 3.0), c + vec2(8.5, -3.0)], stroke);
    } else {
        for r in [4.0_f32, 7.5] {
            let arc = (-4..=4)
                .map(|i| c + vec2(1.0, 0.0) + r * Vec2::angled(i as f32 * 0.22))
                .collect();
            p.add(egui::Shape::line(arc, stroke));
        }
    }
}

/// Loop-one arrows with a small 1 in the middle.
pub fn repeat_one(p: &egui::Painter, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let top = vec![
        c + vec2(-6.2, -0.4),
        c + vec2(-6.2, -2.6),
        c + vec2(-4.4, -4.4),
        c + vec2(5.4, -4.4),
    ];
    p.add(egui::Shape::line(top, stroke));
    p.add(egui::Shape::line(
        vec![
            c + vec2(3.4, -6.3),
            c + vec2(5.4, -4.4),
            c + vec2(3.4, -2.5),
        ],
        stroke,
    ));
    let bottom = vec![
        c + vec2(6.2, 0.4),
        c + vec2(6.2, 2.6),
        c + vec2(4.4, 4.4),
        c + vec2(-5.4, 4.4),
    ];
    p.add(egui::Shape::line(bottom, stroke));
    p.add(egui::Shape::line(
        vec![
            c + vec2(-3.4, 6.3),
            c + vec2(-5.4, 4.4),
            c + vec2(-3.4, 2.5),
        ],
        stroke,
    ));
    let one = Stroke::new(1.4, color);
    p.line_segment([c + vec2(0.4, -2.1), c + vec2(0.4, 2.2)], one);
    p.line_segment([c + vec2(0.4, -2.1), c + vec2(-1.0, -1.0)], one);
}

/// Two corners, pointing out or in.
pub fn full_screen(p: &egui::Painter, c: Pos2, color: Color32, inward: bool) {
    let stroke = Stroke::new(1.8, color);
    for dir in [1.0, -1.0] {
        let (tip, arm) = if inward { (1.5, 5.0) } else { (6.0, -5.0) };
        let tip = c + vec2(tip * dir, -tip * dir);
        p.line_segment([tip, tip + vec2(arm * dir, 0.0)], stroke);
        p.line_segment([tip, tip + vec2(0.0, -arm * dir)], stroke);
    }
}

pub fn draw_note(ui: &egui::Ui, c: Pos2) {
    let p = ui.painter();
    let color = Color32::from_white_alpha(80);
    p.circle_filled(c + vec2(-22.0, 28.0), 12.0, color);
    p.circle_filled(c + vec2(22.0, 20.0), 12.0, color);
    let stroke = Stroke::new(5.0, color);
    p.line_segment([c + vec2(-12.5, 28.0), c + vec2(-12.5, -26.0)], stroke);
    p.line_segment([c + vec2(31.5, 20.0), c + vec2(31.5, -34.0)], stroke);
    p.line_segment(
        [c + vec2(-12.5, -26.0), c + vec2(31.5, -34.0)],
        Stroke::new(9.0, color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_pads_seconds() {
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
        assert_eq!(clock(Duration::from_secs(3600)), "60:00");
    }

    /// Presses at x = 20, moves to 80, then releases. Gives the result of every frame.
    fn slide(song_at_end: &str, moves: bool) -> Vec<Option<f32>> {
        let ctx = egui::Context::default();
        let bar = Rect::from_min_size(pos2(0.0, 10.0), vec2(100.0, 5.0));
        let button = |x: f32, pressed| egui::Event::PointerButton {
            pos: pos2(x, 12.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let end = if moves { 80.0 } else { 20.0 };
        let frames = [
            vec![],
            vec![egui::Event::PointerMoved(pos2(20.0, 12.0))],
            vec![button(20.0, true)],
            vec![egui::Event::PointerMoved(pos2(end, 12.0))],
            vec![button(end, false)],
            vec![],
        ];
        let mut held = None;
        let mut results = Vec::new();
        for (i, events) in frames.into_iter().enumerate() {
            let uri = if i < 3 { "a" } else { song_at_end };
            let input = egui::RawInput {
                events,
                time: Some(i as f64 * 0.05),
                ..Default::default()
            };
            let mut result = None;
            let output = ctx.run_ui(input, |ui| {
                let id = ui.scope_id().with("time");
                let response = ui.interact(bar, id, Sense::click_and_drag());
                result = scrub(&response, bar, uri, &mut held);
            });
            output.drop_without_applying_deltas();
            results.push(result);
        }
        assert!(held.is_none());
        results
    }

    #[test]
    fn wheel_counts_only_inside_the_zone() {
        let zone = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 20.0));
        let turn = |at, unit, y| {
            let ctx = egui::Context::default();
            let wheel = egui::Event::MouseWheel {
                unit,
                delta: vec2(0.0, y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            };
            let mut result = 0.0;
            for events in [vec![egui::Event::PointerMoved(at)], vec![wheel]] {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let output = ctx.run_ui(input, |ui| result = super::wheel(ui, zone));
                output.drop_without_applying_deltas();
            }
            result
        };
        use egui::MouseWheelUnit::{Line, Point};
        assert_eq!(turn(pos2(50.0, 10.0), Line, 1.0), 1.0);
        assert_eq!(turn(pos2(50.0, 10.0), Line, -2.0), -2.0);
        assert_eq!(turn(pos2(50.0, 10.0), Point, 100.0), 2.0);
        assert_eq!(turn(pos2(50.0, 60.0), Line, 1.0), 0.0);
    }

    #[test]
    fn time_bar_seeks_once_on_release() {
        let near = |r: Option<f32>, to: f32| r.is_some_and(|r| (r - to).abs() < 0.001);
        for (moves, to) in [(true, 0.8), (false, 0.2)] {
            let r = slide("a", moves);
            assert!(near(r[4], to), "{r:?}");
            assert_eq!(r.iter().flatten().count(), 1);
        }
        // Another song started while sliding: do not jump in it.
        assert!(slide("b", true).iter().all(Option::is_none));
    }
}
