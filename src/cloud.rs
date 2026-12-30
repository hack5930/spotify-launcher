//! The SoundCloud tab: the real website in its own web view.
//! SoundCloud's API needs a paid account and may not be mixed with other services,
//! so the launcher only shows the site, and presses its play buttons.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use eframe::egui;
use serde_json::Value;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    NewWindowResponse, Rect, Theme, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
};

use crate::player::Playing;

const HOME: &str = "https://soundcloud.com/discover";
const SITE: &str = "https://soundcloud.com/";
/// The site is made for wide windows.
const ZOOM: f64 = 0.8;
/// Logins open in a small window of their own. Everything else goes to the normal browser.
const LOGIN_HOSTS: [&str; 4] = ["soundcloud.com", "google.com", "apple.com", "facebook.com"];

pub struct Cloud {
    view: WebView,
    // The view uses this folder for as long as it lives.
    _context: WebContext,
    pub states: Receiver<Playing>,
    place: Option<Rect>,
    shown: bool,
}

impl Cloud {
    pub fn new(frame: &eframe::Frame, ctx: &egui::Context, volume: f32) -> wry::Result<Self> {
        let (tx, states) = channel();
        let (ctx, opener) = (ctx.clone(), ctx.clone());
        // Its own folder, so the site never meets the Spotify login.
        let mut context = WebContext::new(Some(crate::auth::data_dir().join("soundcloud")));
        let script = format!(
            "window.__launcherVolume = {volume};\n{}",
            include_str!("cloud.js")
        );
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(HOME)
            .with_theme(Theme::Dark)
            .with_background_color((18, 18, 18, 255))
            .with_bounds(away(PhysicalSize::new(800, 500)))
            .with_autoplay(true)
            .with_initialization_script_for_main_only(script, true)
            .with_new_window_req_handler(move |url, _| {
                if is_login(&url) {
                    return NewWindowResponse::Allow;
                }
                if url.starts_with("https://") {
                    opener.open_url(egui::OpenUrl::new_tab(url));
                    opener.request_repaint();
                }
                NewWindowResponse::Deny
            })
            .with_ipc_handler(move |message| {
                if !message.uri().to_string().starts_with(SITE) {
                    return;
                }
                if let Some(playing) = parse(message.body()) {
                    let _ = tx.send(playing);
                    ctx.request_repaint();
                }
            })
            .build_as_child(frame)?;
        view.zoom(ZOOM)?;
        Ok(Self {
            view,
            _context: context,
            states,
            place: None,
            shown: false,
        })
    }

    /// Shows the site at this place, or moves it out of the window.
    /// It is never really hidden, because then the browser may slow the music down.
    pub fn show(&mut self, place: Option<egui::Rect>, scale: f32) {
        let Some(place) = place else {
            if std::mem::take(&mut self.shown) {
                let size = PhysicalSize::new(800, 500);
                let _ = self.view.set_bounds(away(size));
                let _ = self.view.focus_parent();
                self.place = None;
            }
            return;
        };
        let place = place * scale;
        let place = Rect {
            position: PhysicalPosition::new(place.left().round(), place.top().round()).into(),
            size: PhysicalSize::new(place.width().round(), place.height().round()).into(),
        };
        if self.place != Some(place) {
            let _ = self.view.set_bounds(place);
            self.place = Some(place);
        }
        self.shown = true;
    }

    pub fn home(&self) {
        let _ = self.view.load_url(HOME);
    }

    pub fn back(&self) {
        self.run("history.back()");
    }

    pub fn pause(&self) {
        self.run("window.__launcher?.pause()");
    }

    pub fn toggle(&self) {
        self.run("window.__launcher?.toggle()");
    }

    pub fn next(&self) {
        self.run("window.__launcher?.next()");
    }

    pub fn previous(&self) {
        self.run("window.__launcher?.previous()");
    }

    pub fn set_repeat(&self, on: bool) {
        self.run(&format!("window.__launcher?.repeat({on})"));
    }

    pub fn seek(&self, to: Duration) {
        self.run(&format!("window.__launcher?.seek({})", to.as_secs_f32()));
    }

    pub fn set_volume(&self, level: f32) {
        let level = level.clamp(0.0, 1.0);
        self.run(&format!("window.__launcher?.volume({level})"));
    }

    fn run(&self, script: &str) {
        let _ = self.view.evaluate_script(script);
    }
}

fn away(size: PhysicalSize<i32>) -> Rect {
    Rect {
        position: PhysicalPosition::new(-size.width - 100, 0).into(),
        size: size.into(),
    }
}

fn is_login(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        // Login windows can start empty.
        return url == "about:blank";
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let known = |h: &str| host == h || host.strip_suffix(h).is_some_and(|s| s.ends_with('.'));
    LOGIN_HOSTS.iter().any(|h| known(h))
}

/// The message comes from a website, so only expected values pass.
fn parse(text: &str) -> Option<Playing> {
    let value: Value = serde_json::from_str(text).ok()?;
    let mut playing = crate::player::playing(&value)?;
    if playing.title.is_empty() || !playing.uri.starts_with(SITE) {
        playing.uri = format!("soundcloud:{}", playing.title);
    }
    playing.linked = None;
    playing.cover = playing.cover.filter(|url| {
        let host = url
            .strip_prefix("https://")
            .and_then(|u| u.split('/').next());
        host.is_some_and(|h| h.ends_with(".sndcdn.com"))
    });
    Some(playing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_site() {
        let text = |uri: &str, cover: &str| {
            format!(
                r#"{{"uri":"{uri}","title":"T","artist":"A","images":[{{"url":"{cover}","width":500}}],
                "paused":false,"position":10.5,"duration":60000}}"#
            )
        };
        let good = parse(&text(
            "https://soundcloud.com/a/t",
            "https://i1.sndcdn.com/x.jpg",
        ));
        let good = good.unwrap();
        assert_eq!(good.uri, "https://soundcloud.com/a/t");
        assert!(good.cover.is_some() && !good.paused && good.library_uri().is_none());
        let odd = parse(&text(
            "spotify:track:a",
            "https://sndcdn.com.evil.example/x",
        ))
        .unwrap();
        assert_eq!((odd.uri.as_str(), odd.cover), ("soundcloud:T", None));
        assert!(!odd.repeat_one);
        for (mode, expect) in [(0, false), (1, false), (2, true)] {
            let text = format!(
                r#"{{"uri":"https://soundcloud.com/a/t","title":"T","paused":false,
                "position":0,"duration":60000,"repeatMode":{mode}}}"#
            );
            assert_eq!(
                parse(&text).unwrap().repeat_one,
                expect,
                "repeatMode {mode}"
            );
        }
        assert!(parse("junk").is_none());
    }

    #[test]
    fn only_logins_open_inside() {
        assert!(is_login("https://accounts.google.com/o/oauth2"));
        assert!(is_login("https://secure.soundcloud.com/x"));
        assert!(!is_login("https://evilgoogle.com/"));
        assert!(!is_login("https://example.com/?google.com"));
        assert!(!is_login("file:///c:/x"));
    }
}
