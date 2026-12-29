//! Spotify Web API calls, on their own thread so the window never waits.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::auth::{self, Failure, Pending, Token};

const API: &str = "https://api.spotify.com/v1";
/// With a market, Spotify also tells which songs can play there.
const MARKET: &str = "market=from_token";
/// Biggest pages Spotify allows.
const SEARCH_PAGE: usize = 10;
const PAGE: usize = 50;
const SEARCH_LAST: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub length: Duration,
    pub thumb: Option<String>,
    /// False when removed, or not allowed in the user's country.
    pub playable: bool,
    /// Bigger image, for cards.
    pub cover: Option<String>,
}

/// Where a list of songs comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Liked,
    Recent,
    /// Favourites of the last weeks.
    Top,
    /// Favourites of about a year.
    TopYear,
    Search(String),
    Playlist(String),
    Album(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Playlists,
    Albums,
}

/// A playlist or an album.
#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    pub source: Source,
    /// Spotify can play it as a whole. Liked Songs has none.
    pub uri: Option<String>,
    pub title: String,
    pub about: String,
    pub cover: Option<String>,
}

#[derive(Default)]
pub struct Shelf {
    pub sets: Vec<Set>,
    pub loading: bool,
    pub failed: bool,
    pub done: bool,
    next: usize,
}

impl Shelf {
    pub fn can_load(&self) -> bool {
        !self.loading && !self.failed && !self.done
    }
}

#[derive(Default)]
pub struct List {
    pub songs: Vec<Song>,
    pub loading: bool,
    pub failed: bool,
    pub done: bool,
    /// Where the next page starts. Skipped entries count too.
    next: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Artist {
    pub name: String,
    pub picture: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub name: String,
    pub picture: Option<String>,
    pub link: Option<String>,
    pub followers: Option<u64>,
    pub liked: Option<u64>,
    pub playlists: Option<u64>,
    pub albums: Option<u64>,
    pub artists: Vec<Artist>,
}

impl Profile {
    /// Such as "120 liked songs • 1 playlist". Leaves out what Spotify did not tell.
    pub fn about(&self) -> String {
        let parts = [
            (self.liked, "liked song"),
            (self.playlists, "playlist"),
            (self.albums, "album"),
            (self.followers, "follower"),
        ];
        let parts = parts.into_iter().filter_map(|(count, word)| {
            let count = count?;
            Some(format!(
                "{count} {word}{}",
                if count == 1 { "" } else { "s" }
            ))
        });
        parts.collect::<Vec<_>>().join(" • ")
    }
}

#[derive(Default)]
pub struct ProfilePage {
    pub data: Option<Profile>,
    pub loading: bool,
    pub failed: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Login {
    #[default]
    Out,
    Waiting,
    In,
}

#[derive(Default)]
pub struct Shared {
    pub login: Login,
    pub lists: HashMap<Source, List>,
    pub shelves: HashMap<Kind, Shelf>,
    pub profile: ProfilePage,
    /// The saved login is from before Home and playlists. Those need a new one.
    pub old_login: bool,
    /// The saved login is from before the heart button, so it may not change Liked Songs.
    pub cannot_save: bool,
    /// Whether songs are in Liked Songs. `None` while Spotify has not told yet.
    pub saved: HashMap<String, Option<bool>>,
    pub error: Option<String>,
    /// A token the web player asked for.
    pub player_token: Option<String>,
}

pub enum Request {
    Login,
    Callback(String),
    Logout,
    PlayerToken,
    MoreSongs(Source),
    MoreSets(Kind),
    Profile,
    /// Is this song in Liked Songs?
    CheckSaved(String),
    /// Add a song to Liked Songs, or remove it.
    Save {
        uri: String,
        on: bool,
    },
    Play {
        device: String,
        what: Play,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Play {
    Songs {
        uris: Vec<String>,
        position: usize,
    },
    /// A whole playlist or album, from one song or from the start.
    Whole {
        uri: String,
        song: Option<String>,
    },
}

impl Play {
    fn body(&self) -> Value {
        match self {
            Self::Songs { uris, position } => {
                json!({ "uris": uris, "offset": { "position": position } })
            }
            Self::Whole { uri, song: None } => json!({ "context_uri": uri }),
            Self::Whole {
                uri,
                song: Some(song),
            } => json!({ "context_uri": uri, "offset": { "uri": song } }),
        }
    }
}

impl Request {
    /// These must not wait behind long lists.
    fn is_urgent(&self) -> bool {
        !matches!(self, Self::MoreSongs(_) | Self::MoreSets(_) | Self::Profile)
    }
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

pub fn start(ctx: egui::Context) -> (Arc<Mutex<Shared>>, Sender<Request>) {
    let saved = auth::load();
    let shared = Arc::new(Mutex::new(Shared {
        login: if saved.is_some() {
            Login::In
        } else {
            Login::Out
        },
        ..Default::default()
    }));
    let (tx, rx) = channel();
    let worker = Worker {
        agent: agent(),
        shared: shared.clone(),
        ctx,
        token: None,
        pending: None,
    };
    std::thread::spawn(move || worker.run(&rx));
    (shared, tx)
}

struct Worker {
    agent: ureq::Agent,
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    token: Option<Token>,
    pending: Option<Pending>,
}

impl Worker {
    fn run(mut self, requests: &Receiver<Request>) {
        let mut queue = VecDeque::new();
        loop {
            if queue.is_empty() {
                match requests.recv() {
                    Ok(request) => queue.push_back(request),
                    Err(_) => return,
                }
            }
            queue.extend(requests.try_iter());
            let urgent = queue.iter().position(Request::is_urgent).unwrap_or(0);
            let Some(request) = queue.remove(urgent) else {
                continue;
            };
            let result = match request {
                Request::Login => {
                    let (url, pending) = auth::begin();
                    self.pending = Some(pending);
                    self.shared.lock().unwrap().login = Login::Waiting;
                    self.ctx.open_url(egui::OpenUrl::new_tab(url));
                    Ok(())
                }
                Request::Callback(query) => self.finish_login(&query),
                Request::Logout => {
                    self.log_out();
                    Ok(())
                }
                Request::PlayerToken => self.token().map(|token| {
                    self.shared.lock().unwrap().player_token = Some(token);
                }),
                Request::MoreSongs(source) => self.more_songs(&source),
                Request::MoreSets(kind) => self.more_sets(kind),
                Request::Profile => self.profile(),
                Request::CheckSaved(uri) => {
                    self.check_saved(&uri);
                    Ok(())
                }
                Request::Save { uri, on } => self.save(&uri, on),
                Request::Play { device, what } => self.play(&device, &what),
            };
            if let Err(message) = result {
                self.shared.lock().unwrap().error = Some(message);
            }
            self.ctx.request_repaint();
        }
    }

    fn finish_login(&mut self, query: &str) -> Result<(), String> {
        // Ignore answers to a login we did not start.
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        let result = auth::code_from(query, &pending).and_then(|code| {
            auth::finish(&self.agent, &code, &pending).map_err(|e| match e {
                Failure::LoginEnded => "Login failed. Try again".into(),
                Failure::Other(message) => message,
            })
        });
        let mut shared = self.shared.lock().unwrap();
        match result {
            Ok(token) => {
                *shared = Shared {
                    login: Login::In,
                    old_login: !token.complete,
                    cannot_save: !token.can_save,
                    ..Default::default()
                };
                self.token = Some(token);
                Ok(())
            }
            Err(message) => {
                // An older login may still be good.
                shared.login = if auth::load().is_some() {
                    Login::In
                } else {
                    Login::Out
                };
                Err(message)
            }
        }
    }

    fn log_out(&mut self) {
        auth::forget();
        self.token = None;
        *self.shared.lock().unwrap() = Shared::default();
    }

    fn token(&mut self) -> Result<String, String> {
        if let Some(token) = self.token.as_ref().filter(|t| t.is_fresh()) {
            return Ok(token.access.clone());
        }
        let saved = auth::load().ok_or("Log in first")?;
        match auth::refresh(&self.agent, &saved) {
            Ok(token) => {
                let mut shared = self.shared.lock().unwrap();
                shared.old_login = !token.complete;
                shared.cannot_save = !token.can_save;
                drop(shared);
                Ok(self.token.insert(token).access.clone())
            }
            Err(Failure::Other(message)) => Err(message),
            Err(Failure::LoginEnded) => {
                self.log_out();
                Err("Login ended. Log in again".into())
            }
        }
    }

    fn get(&mut self, url: &str) -> Result<Value, String> {
        let auth = format!("Bearer {}", self.token()?);
        let mut answer = self
            .agent
            .get(url)
            .header("Authorization", auth)
            .call()
            .map_err(offline)?;
        if !answer.status().is_success() {
            return Err(self.explain(&mut answer));
        }
        answer
            .body_mut()
            .read_json()
            .map_err(|e| format!("Strange answer from Spotify: {e}"))
    }

    fn explain(&mut self, answer: &mut ureq::http::Response<ureq::Body>) -> String {
        let status = answer.status().as_u16();
        if status == 401 {
            // Get a new token on the next try.
            self.token = None;
        }
        let wait = answer
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body: Value = answer.body_mut().read_json().unwrap_or_default();
        problem(status, wait.as_deref(), body["error"]["message"].as_str())
    }

    fn more_songs(&mut self, source: &Source) -> Result<(), String> {
        let start = match self.shared.lock().unwrap().lists.get(source) {
            Some(list) if list.loading => list.next,
            _ => return Ok(()),
        };
        let result = self.get(&songs_url(source, start));

        let mut shared = self.shared.lock().unwrap();
        // Gone after a logout.
        let Some(list) = shared.lists.get_mut(source) else {
            return Ok(());
        };
        list.loading = false;
        list.failed = result.is_err();
        let body = result?;
        let page = match source {
            Source::Search(_) => &body["tracks"],
            _ => &body,
        };
        let count = page["items"].as_array().map_or(0, Vec::len);
        for song in songs(page) {
            // The history holds a song once per play.
            if *source != Source::Recent || !list.songs.iter().any(|s| s.uri == song.uri) {
                list.songs.push(song);
            }
        }
        list.next += count;
        list.done = match source {
            Source::Recent | Source::Top | Source::TopYear => true,
            Source::Search(_) if list.next + SEARCH_PAGE > SEARCH_LAST => true,
            _ => count == 0 || page["next"].is_null(),
        };
        Ok(())
    }

    fn more_sets(&mut self, kind: Kind) -> Result<(), String> {
        let start = match self.shared.lock().unwrap().shelves.get(&kind) {
            Some(shelf) if shelf.loading => shelf.next,
            _ => return Ok(()),
        };
        let path = match kind {
            Kind::Playlists => "playlists",
            Kind::Albums => "albums",
        };
        let result = self.get(&format!("{API}/me/{path}?limit={PAGE}&offset={start}"));
        let mut shared = self.shared.lock().unwrap();
        let Some(shelf) = shared.shelves.get_mut(&kind) else {
            return Ok(());
        };
        shelf.loading = false;
        shelf.failed = result.is_err();
        let page = result?;
        let items = page["items"].as_array().map_or(&[][..], Vec::as_slice);
        shelf.sets.extend(items.iter().filter_map(|v| set(kind, v)));
        shelf.next += items.len();
        shelf.done = items.is_empty() || page["next"].is_null();
        Ok(())
    }

    fn profile(&mut self) -> Result<(), String> {
        let me = self.get(&format!("{API}/me"));
        {
            let mut shared = self.shared.lock().unwrap();
            // Gone after a logout.
            if !shared.profile.loading {
                return Ok(());
            }
            shared.profile.failed = me.is_err();
            shared.profile.loading = me.is_ok();
        }
        let mut found = profile(&me?);
        // Show the name and picture at once. The rest is extra, so problems there stay quiet.
        self.shared.lock().unwrap().profile.data = Some(found.clone());
        self.ctx.request_repaint();
        let mut total = |path: &str| {
            let page = self.get(&format!("{API}/me/{path}?limit=1")).ok()?;
            page["total"].as_u64()
        };
        found.liked = total("tracks");
        found.playlists = total("playlists");
        found.albums = total("albums");
        if let Ok(page) = self.get(&format!(
            "{API}/me/top/artists?limit=20&time_range=short_term"
        )) {
            found.artists = artists_of(&page);
        }
        let mut shared = self.shared.lock().unwrap();
        if shared.profile.loading {
            shared.profile.loading = false;
            shared.profile.data = Some(found);
        }
        Ok(())
    }

    /// Problems stay quiet: the heart is then just empty, and adding a song twice does no harm.
    fn check_saved(&mut self, uri: &str) {
        let Ok(answer) = self.get(&library_url("/contains", uri)) else {
            return;
        };
        // A click on the heart meanwhile counts more than this answer.
        if let Some(state @ None) = self.shared.lock().unwrap().saved.get_mut(uri) {
            *state = answer[0].as_bool();
        }
    }

    fn save(&mut self, uri: &str, on: bool) -> Result<(), String> {
        let result = self.send_save(uri, on);
        let mut shared = self.shared.lock().unwrap();
        if result.is_err() {
            // The heart changed at once on the click. Take that back.
            if let Some(state) = shared.saved.get_mut(uri) {
                *state = Some(!on);
            }
            return result;
        }
        // Load Liked Songs again when it is shown next.
        shared.lists.remove(&Source::Liked);
        if let Some(count) = shared.profile.data.as_mut().and_then(|p| p.liked.as_mut()) {
            *count = if on {
                *count + 1
            } else {
                count.saturating_sub(1)
            };
        }
        Ok(())
    }

    fn send_save(&mut self, uri: &str, on: bool) -> Result<(), String> {
        let url = library_url("", uri);
        let auth = format!("Bearer {}", self.token()?);
        let answer = if on {
            let request = self.agent.put(&url).header("Authorization", auth);
            request.send_empty()
        } else {
            let request = self.agent.delete(&url).header("Authorization", auth);
            request.call()
        };
        let mut answer = answer.map_err(offline)?;
        if answer.status().is_success() {
            return Ok(());
        }
        Err(self.explain(&mut answer))
    }

    fn play(&mut self, device: &str, what: &Play) -> Result<(), String> {
        let url = format!("{API}/me/player/play?device_id={device}");
        let body = what.body();
        for attempt in 0.. {
            let auth = format!("Bearer {}", self.token()?);
            let mut answer = self
                .agent
                .put(&url)
                .header("Authorization", auth)
                .send_json(&body)
                .map_err(offline)?;
            if answer.status().is_success() {
                self.shared.lock().unwrap().error = None;
                break;
            }
            // A new player can take a moment to show up at Spotify.
            if answer.status().as_u16() == 404 && attempt < 3 {
                std::thread::sleep(Duration::from_millis(700));
                continue;
            }
            return Err(self.explain(&mut answer));
        }
        Ok(())
    }
}

fn offline(error: ureq::Error) -> String {
    format!("Cannot reach Spotify: {error}")
}

fn problem(status: u16, wait: Option<&str>, message: Option<&str>) -> String {
    match (status, wait) {
        (429, Some(s)) => format!("Too many requests. Spotify says wait {s} s"),
        (429, None) => "Too many requests. Wait a bit".into(),
        (403, _) if message.is_some_and(|m| m.contains("Restriction")) => {
            "Spotify does not allow this song here. It may be removed".into()
        }
        (401, _) => "Login expired. Try again".into(),
        _ => format!(
            "Spotify error {status}: {}",
            message.unwrap_or("no details")
        ),
    }
}

fn library_url(path: &str, uri: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("uris", uri)
        .finish();
    format!("{API}/me/library{path}?{query}")
}

fn songs_url(source: &Source, start: usize) -> String {
    match source {
        Source::Liked => format!("{API}/me/tracks?limit={PAGE}&offset={start}&{MARKET}"),
        Source::Recent => format!("{API}/me/player/recently-played?limit={PAGE}"),
        Source::Top => format!("{API}/me/top/tracks?limit={PAGE}&time_range=short_term"),
        Source::TopYear => format!("{API}/me/top/tracks?limit={PAGE}&time_range=long_term"),
        Source::Search(query) => {
            let q = form_urlencoded::Serializer::new(String::new())
                .append_pair("q", query)
                .finish();
            format!("{API}/search?{q}&type=track&limit={SEARCH_PAGE}&offset={start}")
        }
        Source::Playlist(id) => {
            format!("{API}/playlists/{id}/items?limit={PAGE}&offset={start}&{MARKET}")
        }
        Source::Album(id) => {
            format!("{API}/albums/{id}/tracks?limit={PAGE}&offset={start}&{MARKET}")
        }
    }
}

fn songs(page: &Value) -> impl Iterator<Item = Song> + '_ {
    let items = page["items"].as_array().into_iter().flatten();
    items.filter_map(|item| {
        // Playlists wrap songs in `item`, Liked Songs and history in `track`.
        let inner = ["item", "track"].iter().map(|k| &item[*k]);
        song(inner.into_iter().find(|v| v.is_object()).unwrap_or(item))
    })
}

fn set(kind: Kind, value: &Value) -> Option<Set> {
    let (value, about) = match kind {
        Kind::Playlists => {
            let owner = value["owner"]["display_name"].as_str().unwrap_or("");
            (value, format!("Playlist • {owner}"))
        }
        Kind::Albums => {
            let album = &value["album"];
            (album, format!("Album • {}", artists(album)?))
        }
    };
    let id = value["id"].as_str()?.to_string();
    Some(Set {
        source: match kind {
            Kind::Playlists => Source::Playlist(id),
            Kind::Albums => Source::Album(id),
        },
        uri: Some(value["uri"].as_str()?.into()),
        title: value["name"].as_str()?.into(),
        about,
        cover: image_url(&value["images"], 200),
    })
}

fn profile(me: &Value) -> Profile {
    let name = me["display_name"].as_str().filter(|n| !n.is_empty());
    Profile {
        name: name.or(me["id"].as_str()).unwrap_or("Spotify user").into(),
        picture: image_url(&me["images"], 160),
        link: me["external_urls"]["spotify"].as_str().map(Into::into),
        followers: me["followers"]["total"].as_u64(),
        ..Default::default()
    }
}

fn artists_of(page: &Value) -> Vec<Artist> {
    let items = page["items"].as_array().into_iter().flatten();
    let artist = |v: &Value| {
        Some(Artist {
            name: v["name"].as_str()?.into(),
            picture: image_url(&v["images"], 200),
        })
    };
    items.filter_map(artist).collect()
}

fn artists(value: &Value) -> Option<String> {
    let names = value["artists"].as_array()?.iter();
    let names: Vec<_> = names.filter_map(|a| a["name"].as_str()).collect();
    Some(names.join(", "))
}

fn song(value: &Value) -> Option<Song> {
    // Files from the user's own disk cannot play here.
    if value["is_local"] == true {
        return None;
    }
    Some(Song {
        uri: value["uri"].as_str()?.into(),
        title: value["name"].as_str()?.into(),
        artist: artists(value)?,
        length: Duration::from_millis(value["duration_ms"].as_u64().unwrap_or(0)),
        thumb: image_url(&value["album"]["images"], 64),
        playable: value["is_playable"] != false,
        cover: image_url(&value["album"]["images"], 200),
    })
}

/// The smallest image that is at least `wanted` wide, else the biggest one.
pub fn image_url(images: &Value, wanted: u64) -> Option<String> {
    let width = |v: &&Value| v["width"].as_u64().unwrap_or(0);
    let images = images.as_array()?;
    images
        .iter()
        .filter(|v| width(v) >= wanted)
        .min_by_key(width)
        .or_else(|| images.iter().max_by_key(width))?["url"]
        .as_str()
        .map(Into::into)
}

impl List {
    pub fn can_load(&self) -> bool {
        !self.loading && !self.failed && !self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(uri: &str) -> Value {
        json!({ "uri": uri, "name": "Song", "duration_ms": 61000,
            "artists": [{ "name": "A" }, { "name": "B" }],
            "album": { "images": [{ "url": "big", "width": 640 }, { "url": "mid", "width": 300 },
                { "url": "small", "width": 64 }] } })
    }

    #[test]
    fn reads_both_list_shapes() {
        let search = json!({ "items": [track("a"), null, track("b")] });
        let liked = json!({ "items": [{ "track": track("a") }, { "track": null }] });
        let found: Vec<_> = songs(&search).collect();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].artist, "A, B");
        assert_eq!(found[0].thumb.as_deref(), Some("small"));
        assert_eq!(songs(&liked).count(), 1);
    }

    #[test]
    fn reads_playlists_and_albums() {
        let playlist = json!({ "id": "p", "uri": "spotify:playlist:p", "name": "Mix",
            "images": null, "owner": { "display_name": "Me" } });
        let found = set(Kind::Playlists, &playlist).unwrap();
        assert_eq!(found.source, Source::Playlist("p".into()));
        assert_eq!((found.about.as_str(), found.cover), ("Playlist • Me", None));
        let album = json!({ "album": { "id": "a", "uri": "spotify:album:a", "name": "LP",
            "artists": [{ "name": "X" }], "images": [{ "url": "c", "width": 300 }] } });
        let found = set(Kind::Albums, &album).unwrap();
        assert_eq!(
            (found.about.as_str(), found.cover.as_deref()),
            ("Album • X", Some("c"))
        );
        assert!(set(Kind::Playlists, &Value::Null).is_none());

        let mut local = track("spotify:local:x");
        local["is_local"] = true.into();
        let items = json!({ "items": [{ "item": track("a") }, { "item": local }] });
        assert_eq!(songs(&items).count(), 1);

        let mut gone = track("g");
        gone["is_playable"] = false.into();
        assert!(!song(&gone).unwrap().playable);
        assert!(song(&track("a")).unwrap().playable);
    }

    #[test]
    fn reads_the_profile() {
        let me = json!({ "id": "x", "display_name": "Ann", "images": [{ "url": "p", "width": 300 }],
            "external_urls": { "spotify": "https://open.spotify.com/user/x" } });
        let mut found = profile(&me);
        assert_eq!(
            (found.name.as_str(), found.picture.as_deref()),
            ("Ann", Some("p"))
        );
        assert_eq!(found.about(), "");
        found.liked = Some(120);
        found.playlists = Some(1);
        assert_eq!(found.about(), "120 liked songs • 1 playlist");
        assert_eq!(
            profile(&json!({ "id": "x", "display_name": null })).name,
            "x"
        );
        let page = json!({ "items": [{ "name": "A", "images": [] }, null] });
        assert_eq!(artists_of(&page).len(), 1);
    }

    #[test]
    fn play_bodies() {
        let whole = Play::Whole {
            uri: "c".into(),
            song: Some("s".into()),
        };
        assert_eq!(
            whole.body(),
            json!({ "context_uri": "c", "offset": { "uri": "s" } })
        );
        let songs = Play::Songs {
            uris: vec!["a".into()],
            position: 0,
        };
        assert_eq!(
            songs.body(),
            json!({ "uris": ["a"], "offset": { "position": 0 } })
        );
    }

    #[test]
    fn library_urls() {
        assert_eq!(
            library_url("/contains", "spotify:track:a"),
            "https://api.spotify.com/v1/me/library/contains?uris=spotify%3Atrack%3Aa"
        );
    }

    #[test]
    fn picks_a_fitting_image() {
        let images = &track("a")["album"]["images"];
        assert_eq!(image_url(images, 100).as_deref(), Some("mid"));
        assert_eq!(image_url(images, 9000).as_deref(), Some("big"));
        assert_eq!(image_url(&json!([]), 64), None);
    }

    #[test]
    fn explains_problems() {
        assert!(problem(429, Some("30"), None).contains("30 s"));
        assert!(problem(403, None, Some("Restriction violated")).contains("removed"));
        assert!(problem(403, None, Some("Premium required")).contains("Premium required"));
    }

    /// Real network check. Sends a made-up token, so Spotify must answer 401.
    #[test]
    #[ignore = "needs internet"]
    fn reaches_spotify() {
        let mut answer = agent()
            .get(format!("{API}/me/tracks"))
            .header("Authorization", "Bearer x")
            .call()
            .unwrap();
        assert_eq!(answer.status().as_u16(), 401);
        assert!(answer.body_mut().read_json::<Value>().unwrap()["error"].is_object());

        let url = library_url("", "spotify:track:7a3LWj5xSFhFRYmztS8wgK");
        let put = agent().put(&url).header("Authorization", "Bearer x");
        assert_eq!(put.send_empty().unwrap().status().as_u16(), 401);
        let delete = agent().delete(&url).header("Authorization", "Bearer x");
        assert_eq!(delete.call().unwrap().status().as_u16(), 401);
    }
}
