//! Spotify's official web player, running in a hidden web view.

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crate::api::{Artist, Set};
use eframe::egui;
use serde_json::Value;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

pub struct Playing {
    pub uri: String,
    /// The song that was asked for, when Spotify plays another copy of it.
    pub linked: Option<String>,
    pub title: String,
    pub artist: String,
    pub first_artist: String,
    /// To open their pages. Empty for SoundCloud.
    pub by: Vec<Artist>,
    pub album: Option<Set>,
    pub cover: Option<String>,
    pub paused: bool,
    pub repeat_one: bool,
    pub length: Duration,
    position: Duration,
    read_at: Instant,
}

impl Playing {
    pub fn position(&self) -> Duration {
        let moved = if self.paused {
            Duration::ZERO
        } else {
            self.read_at.elapsed()
        };
        (self.position + moved).min(self.length)
    }

    /// Shows a seek at once, before the player reports it.
    pub fn moved_to(&mut self, to: Duration) {
        self.position = to;
        self.read_at = Instant::now();
    }

    /// The song as it is kept in Liked Songs. None for what cannot be there, such as ads.
    pub fn library_uri(&self) -> Option<&str> {
        let uri = self.linked.as_deref().unwrap_or(&self.uri);
        uri.starts_with("spotify:track:").then_some(uri)
    }

    pub fn is(&self, uri: &str) -> bool {
        self.uri == uri || self.linked.as_deref() == Some(uri)
    }
}

pub enum Event {
    Loaded,
    NeedsToken,
    Ready(String),
    NotReady,
    State(Option<Box<Playing>>),
    Error(String),
}

pub struct Player {
    view: WebView,
    // The view uses this folder for as long as it lives.
    _context: WebContext,
    pub events: Receiver<Event>,
}

impl Player {
    pub fn new(cc: &eframe::CreationContext<'_>) -> wry::Result<Self> {
        let (tx, events) = channel();
        let ctx: egui::Context = cc.egui_ctx.clone();
        let page = format!("http://{}/player", crate::server::ADDRESS);
        let origin = format!("http://{}/", crate::server::ADDRESS);
        let mut context = WebContext::new(Some(crate::auth::data_dir().join("webview")));
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(page)
            // Must count as visible. A page that was never visible loads no sound.
            // So it is tiny and sits just outside the window.
            .with_visible(true)
            .with_focused(false)
            .with_bounds(Rect {
                position: LogicalPosition::new(-8, -8).into(),
                size: LogicalSize::new(4, 4).into(),
            })
            .with_autoplay(true)
            .with_ipc_handler(move |message| {
                if !message.uri().to_string().starts_with(&origin) {
                    return;
                }
                if let Some(event) = parse(message.body()) {
                    let _ = tx.send(event);
                    ctx.request_repaint();
                }
            })
            .build_as_child(cc)?;
        Ok(Self {
            view,
            _context: context,
            events,
        })
    }

    pub fn connect(&self, volume: f32) {
        self.run(&format!("connectPlayer({volume})"));
    }

    pub fn disconnect(&self) {
        self.run("disconnectPlayer()");
    }

    pub fn give_token(&self, token: &str) {
        self.run(&format!("giveToken({})", Value::from(token)));
    }

    pub fn toggle(&self) {
        self.run("player?.togglePlay()");
    }

    pub fn pause(&self) {
        self.run("player?.pause()");
    }

    pub fn next(&self) {
        self.run("player?.nextTrack()");
    }

    pub fn previous(&self) {
        self.run("player?.previousTrack()");
    }

    pub fn seek(&self, to: Duration) {
        self.run(&format!("player?.seek({})", to.as_millis()));
    }

    pub fn set_volume(&self, level: f32) {
        self.run(&format!("player?.setVolume({})", level.clamp(0.0, 1.0)));
    }

    fn run(&self, script: &str) {
        let _ = self.view.evaluate_script(script);
    }
}

fn parse(text: &str) -> Option<Event> {
    let message: Value = serde_json::from_str(text).ok()?;
    let value = &message["value"];
    Some(match message["type"].as_str()? {
        "loaded" => Event::Loaded,
        "token" => Event::NeedsToken,
        "ready" => Event::Ready(value.as_str()?.into()),
        "not_ready" => Event::NotReady,
        "error" => Event::Error(value.as_str()?.into()),
        "state" => Event::State(playing(value).map(Box::new)),
        _ => return None,
    })
}

pub fn playing(value: &Value) -> Option<Playing> {
    let millis = |name: &str| Duration::from_millis(value[name].as_f64().unwrap_or(0.0) as u64);
    Some(Playing {
        uri: value["uri"].as_str()?.into(),
        linked: value["linked"].as_str().map(Into::into),
        title: value["title"].as_str()?.into(),
        artist: value["artist"].as_str().unwrap_or("").into(),
        first_artist: value["firstArtist"].as_str().unwrap_or("").into(),
        by: crate::api::artist_links(value),
        album: crate::api::album(&value["album"]),
        cover: crate::api::image_url(&value["images"], 640),
        paused: value["paused"].as_bool().unwrap_or(true),
        repeat_one: value["repeatMode"].as_u64() == Some(2),
        length: millis("duration"),
        position: millis("position"),
        read_at: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_player_messages() {
        let text = r#"{"type":"state","value":{"uri":"spotify:track:b","linked":"spotify:track:a",
            "title":"Song","artist":"X, Y","images":[{"url":"big","width":640}],
            "paused":true,"position":1500,"duration":60000}}"#;
        let Some(Event::State(Some(p))) = parse(text) else {
            panic!("not a state")
        };
        assert!(p.is("spotify:track:a") && p.is("spotify:track:b") && !p.is("spotify:track:c"));
        assert_eq!(p.library_uri(), Some("spotify:track:a"));
        assert_eq!(p.position(), Duration::from_millis(1500));
        assert_eq!(p.cover.as_deref(), Some("big"));
        assert!(!p.repeat_one);
        for (mode, expect) in [(0, false), (1, false), (2, true)] {
            let text = format!(
                r#"{{"type":"state","value":{{"uri":"spotify:track:b","title":"Song",
                "paused":false,"position":0,"duration":60000,"repeatMode":{mode}}}}}"#
            );
            let Some(Event::State(Some(p))) = parse(&text) else {
                panic!("not a state")
            };
            assert_eq!(p.repeat_one, expect, "repeatMode {mode}");
        }
        assert!(matches!(
            parse(r#"{"type":"state","value":null}"#),
            Some(Event::State(None))
        ));
        assert!(matches!(
            parse(r#"{"type":"token"}"#),
            Some(Event::NeedsToken)
        ));
        assert!(parse("junk").is_none());
    }
}
