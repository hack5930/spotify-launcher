//! Spotify Web API calls, on their own thread so the window never waits.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

#[derive(Clone, Debug, Default, PartialEq)]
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
    /// The song as it is kept in playlists and Liked Songs. Spotify can play another copy of it.
    pub kept: String,
    /// Place in its list at Spotify. Entries that cannot be shown count too.
    pub place: usize,
    /// The artists one by one, to open their pages.
    pub by: Vec<Artist>,
    /// Songs of an album page come without it.
    pub album: Option<Set>,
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
    /// The best known songs of an artist.
    Artist {
        id: String,
        name: String,
    },
}

/// Where a list of cards comes from. The text is what was searched.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Cards {
    Artists(String),
    Albums(String),
    Playlists(String),
    /// Records of the artist with this ID.
    By(String, Group),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Albums,
    Singles,
    AppearsOn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Card {
    Artist(Artist),
    Set(Set),
}

#[derive(Default)]
pub struct CardList {
    pub cards: Vec<Card>,
    pub loading: bool,
    pub failed: bool,
    pub done: bool,
    next: usize,
}

/// What Spotify thinks was meant.
#[derive(Clone, Debug, PartialEq)]
pub enum Top {
    Song(Song),
    Card(Card),
}

/// The first answer to a search. The songs and cards go to their own lists.
#[derive(Default)]
pub struct Find {
    pub top: Option<Top>,
    pub loading: bool,
    pub failed: bool,
    pub ready: bool,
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
    /// A playlist of the user.
    pub owned: bool,
    /// The user may change its songs.
    pub editable: bool,
    /// The artists of an album.
    pub by: Vec<Artist>,
    /// Such as "Single • 2024". Empty for playlists.
    pub detail: String,
}

#[derive(Default)]
pub struct Shelf {
    pub sets: Vec<Set>,
    pub loading: bool,
    pub failed: bool,
    pub done: bool,
    next: usize,
}

/// A change to playlists or the library.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Create {
        name: String,
        song: Option<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete(Set),
    Add {
        id: String,
        title: String,
        song: String,
    },
    Remove {
        id: String,
        song: String,
    },
    /// Move the song at one place in front of the song at another place.
    Move {
        id: String,
        from: usize,
        before: usize,
    },
}

impl Edit {
    /// Method, address and body of the call.
    fn call(&self) -> (&'static str, String, Value) {
        let items = |id: &str| format!("{API}/playlists/{id}/items");
        match self {
            Self::Create { name, .. } => (
                "POST",
                format!("{API}/me/playlists"),
                json!({ "name": name, "public": false }),
            ),
            Self::Rename { id, name } => (
                "PUT",
                format!("{API}/playlists/{id}"),
                json!({ "name": name }),
            ),
            Self::Delete(set) => {
                let uri = set.uri.as_deref().unwrap_or("");
                ("DELETE", library_url("", uri), Value::Null)
            }
            Self::Add { id, song, .. } => ("POST", items(id), json!({ "uris": [song] })),
            Self::Remove { id, song } => {
                ("DELETE", items(id), json!({ "items": [{ "uri": song }] }))
            }
            Self::Move { id, from, before } => (
                "PUT",
                items(id),
                json!({ "range_start": from, "insert_before": before, "range_length": 1 }),
            ),
        }
    }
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

/// Often only a name and ID, because songs come without pictures of their artists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Artist {
    pub id: String,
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
    pub finds: HashMap<String, Find>,
    pub cards: HashMap<Cards, CardList>,
    /// Pictures of artists by ID. `None` while Spotify has not told yet.
    pub portraits: HashMap<String, Option<String>>,
    /// The saved login is from before Home and playlists. Those need a new one.
    pub old_login: bool,
    /// The saved login is from before the heart button, so it may not change Liked Songs.
    pub cannot_save: bool,
    /// The same for playlists.
    pub cannot_edit: bool,
    /// Whether songs are in Liked Songs. `None` while Spotify has not told yet.
    pub saved: HashMap<String, Option<bool>>,
    pub error: Option<String>,
    /// Good news, and since when it shows.
    pub notice: Option<(String, Instant)>,
    /// A token the web player asked for.
    pub player_token: Option<String>,
    /// Previous loop state to restore after a failed repeat request.
    pub repeat_failed: Option<bool>,
}

impl Shared {
    pub fn playlists(&self) -> impl Iterator<Item = &Set> {
        let shelf = self.shelves.get(&Kind::Playlists);
        shelf.into_iter().flat_map(|s| &s.sets)
    }
}

pub enum Request {
    Login,
    Callback(String),
    Logout,
    PlayerToken,
    MoreSongs(Source),
    MoreSets(Kind),
    MoreCards(Cards),
    /// Everything that fits these words.
    Search(String),
    /// The picture of the artist with this ID.
    Portrait(String),
    Profile,
    /// Is this song in Liked Songs?
    CheckSaved(String),
    /// Add a song to Liked Songs, or remove it.
    Save {
        uri: String,
        on: bool,
    },
    Edit(Edit),
    /// Play this song after the current one.
    Queue {
        device: String,
        uri: String,
        title: String,
    },
    /// Loop the current song, or turn looping off.
    Repeat {
        device: String,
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
        !matches!(
            self,
            Self::MoreSongs(_)
                | Self::MoreSets(_)
                | Self::MoreCards(_)
                | Self::Portrait(_)
                | Self::Profile
        )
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
        me: None,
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
    /// Spotify ID of the user.
    me: Option<String>,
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
            if let Request::Search(old) = &request
                && queue.iter().any(|r| matches!(r, Request::Search(_)))
            {
                // The user typed on, so nobody waits for this one.
                self.shared.lock().unwrap().finds.remove(old);
                continue;
            }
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
                Request::MoreCards(cards) => self.more_cards(&cards),
                Request::Search(query) => self.search(&query),
                Request::Portrait(id) => {
                    self.portrait(id);
                    Ok(())
                }
                Request::Profile => self.profile(),
                Request::CheckSaved(uri) => {
                    self.check_saved(&uri);
                    Ok(())
                }
                Request::Save { uri, on } => self.save(&uri, on),
                Request::Edit(edit) => self.edit(&edit),
                Request::Queue { device, uri, title } => self.queue(&device, &uri, &title),
                Request::Repeat { device, on } => self.repeat(&device, on),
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
                    cannot_edit: !token.can_edit,
                    ..Default::default()
                };
                self.token = Some(token);
                self.me = None;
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
        self.me = None;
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
                shared.cannot_edit = !token.can_edit;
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
        list.take(source, &body);
        Ok(())
    }

    fn more_cards(&mut self, cards: &Cards) -> Result<(), String> {
        let start = match self.shared.lock().unwrap().cards.get(cards) {
            Some(list) if list.loading => list.next,
            _ => return Ok(()),
        };
        let result = self.get(&cards_url(cards, start));
        let me = self.me.clone().unwrap_or_default();
        let mut shared = self.shared.lock().unwrap();
        let Some(list) = shared.cards.get_mut(cards) else {
            return Ok(());
        };
        list.loading = false;
        list.failed = result.is_err();
        list.take(cards, &result?, &me);
        Ok(())
    }

    /// One call for the whole first page of results.
    fn search(&mut self, query: &str) -> Result<(), String> {
        let url = search_url(query, "track,artist,album,playlist", 0);
        let result = self.get(&format!("{url}&best_match=true"));
        // Tells which playlists are the user's own. The results are good without it too.
        let me = self.me().unwrap_or_default();
        let mut shared = self.shared.lock().unwrap();
        // Gone after a logout.
        let Some(find) = shared.finds.get_mut(query) else {
            return Ok(());
        };
        find.loading = false;
        find.failed = result.is_err();
        let body = result?;
        find.ready = true;
        find.top = top(query, &body, &me);
        let source = Source::Search(query.into());
        let mut list = List::default();
        list.take(&source, &body);
        shared.lists.insert(source, list);
        for cards in [Cards::Artists, Cards::Albums, Cards::Playlists] {
            let cards = cards(query.into());
            let mut list = CardList::default();
            list.take(&cards, &body, &me);
            shared.cards.insert(cards, list);
        }
        Ok(())
    }

    /// Problems stay quiet: the page then shows the first letter of the name.
    fn portrait(&mut self, id: String) {
        if let Ok(artist) = self.get(&format!("{API}/artists/{id}")) {
            let picture = image_url(&artist["images"], 200);
            self.shared.lock().unwrap().portraits.insert(id, picture);
        }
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
        // The owner tells which playlists the user may change.
        let result = self.me().and_then(|me| {
            let page = self.get(&format!("{API}/me/{path}?limit={PAGE}&offset={start}"))?;
            Ok((me, page))
        });
        let mut shared = self.shared.lock().unwrap();
        let Some(shelf) = shared.shelves.get_mut(&kind) else {
            return Ok(());
        };
        shelf.loading = false;
        shelf.failed = result.is_err();
        let (me, page) = result?;
        let items = page["items"].as_array().map_or(&[][..], Vec::as_slice);
        shelf
            .sets
            .extend(items.iter().filter_map(|v| set(kind, v, &me)));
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

    fn me(&mut self) -> Result<String, String> {
        if let Some(me) = &self.me {
            return Ok(me.clone());
        }
        let me = self.get(&format!("{API}/me"))?;
        let me = me["id"].as_str().unwrap_or("").to_string();
        self.me = Some(me.clone());
        Ok(me)
    }

    /// Sends a change. The answer may be empty.
    fn send(&mut self, method: &str, url: &str, body: &Value) -> Result<Value, String> {
        let auth = format!("Bearer {}", self.token()?);
        let mut answer = send(&self.agent, method, url, &auth, body).map_err(offline)?;
        if !answer.status().is_success() {
            return Err(self.explain(&mut answer));
        }
        Ok(answer.body_mut().read_json().unwrap_or_default())
    }

    fn edit(&mut self, edit: &Edit) -> Result<(), String> {
        let (method, url, body) = edit.call();
        let result = self.send(method, &url, &body);
        let me = self.me.clone().unwrap_or_default();
        let holder = self.shared.clone();
        let mut shared = holder.lock().unwrap();
        let notice = match edit {
            Edit::Create { name, song } => {
                let answer = result?;
                if let Some(new) = set(Kind::Playlists, &answer, &me)
                    && let Some(shelf) = shared.shelves.get_mut(&Kind::Playlists)
                {
                    // It is ours, also when we do not know our own ID yet.
                    let new = Set {
                        owned: true,
                        editable: true,
                        ..new
                    };
                    shelf.sets.insert(0, new);
                    shelf.next += 1;
                }
                match (song, answer["id"].as_str()) {
                    (Some(song), Some(id)) => {
                        drop(shared);
                        return self.edit(&Edit::Add {
                            id: id.into(),
                            title: name.clone(),
                            song: song.clone(),
                        });
                    }
                    _ => format!("Created {name}"),
                }
            }
            Edit::Rename { id, name } => {
                result?;
                let source = Source::Playlist(id.clone());
                if let Some(shelf) = shared.shelves.get_mut(&Kind::Playlists) {
                    for set in shelf.sets.iter_mut().filter(|s| s.source == source) {
                        set.title = name.clone();
                    }
                }
                format!("Renamed to {name}")
            }
            Edit::Delete(gone) => {
                result?;
                for shelf in shared.shelves.values_mut() {
                    let before = shelf.sets.len();
                    shelf.sets.retain(|s| s.source != gone.source);
                    shelf.next = shelf.next.saturating_sub(before - shelf.sets.len());
                }
                shared.lists.remove(&gone.source);
                if let Some(uri) = &gone.uri {
                    shared.saved.insert(uri.clone(), Some(false));
                }
                let word = if gone.owned { "Deleted" } else { "Removed" };
                format!("{word} {}", gone.title)
            }
            Edit::Add { id, title, .. } => {
                result?;
                // Loads again when it is shown next.
                shared.lists.remove(&Source::Playlist(id.clone()));
                format!("Added to {title}")
            }
            Edit::Remove { id, .. } | Edit::Move { id, .. } => {
                if let Err(message) = result {
                    // The screen already shows the change. Load the real list again.
                    shared.lists.remove(&Source::Playlist(id.clone()));
                    return Err(message);
                }
                match edit {
                    Edit::Remove { .. } => "Removed from the playlist".into(),
                    _ => return Ok(()),
                }
            }
        };
        shared.notice = Some((notice, Instant::now()));
        Ok(())
    }

    fn queue(&mut self, device: &str, uri: &str, title: &str) -> Result<(), String> {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("uri", uri)
            .append_pair("device_id", device)
            .finish();
        self.send(
            "POST",
            &format!("{API}/me/player/queue?{query}"),
            &Value::Null,
        )?;
        let text = format!("Added {title} to the queue");
        self.shared.lock().unwrap().notice = Some((text, Instant::now()));
        Ok(())
    }

    fn repeat(&mut self, device: &str, on: bool) -> Result<(), String> {
        let result = self.send("PUT", &repeat_url(device, on), &Value::Null);
        if result.is_err() {
            // The loop button changed at once on the click. Take that back.
            self.shared.lock().unwrap().repeat_failed = Some(!on);
        }
        result.map(|_| ())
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
        // Load the library again when it is shown next.
        let kind = match uri.split(':').nth(1) {
            Some("album") => Some(Kind::Albums),
            Some("playlist") => Some(Kind::Playlists),
            _ => None,
        };
        if let Some(kind) = kind {
            shared.shelves.remove(&kind);
            let word = if on { "Added to" } else { "Removed from" };
            shared.notice = Some((format!("{word} your library"), Instant::now()));
            return Ok(());
        }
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

fn send(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    auth: &str,
    body: &Value,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    let request = match method {
        "POST" => agent.post(url),
        "PUT" => agent.put(url),
        // Songs to remove from a playlist go in the body.
        _ => agent.delete(url).force_send_body(),
    };
    let request = request.header("Authorization", auth);
    if body.is_null() {
        request.send_empty()
    } else {
        request.send_json(body)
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

fn repeat_url(device: &str, on: bool) -> String {
    let state = if on { "track" } else { "off" };
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("state", state)
        .append_pair("device_id", device)
        .finish();
    format!("{API}/me/player/repeat?{query}")
}

fn songs_url(source: &Source, start: usize) -> String {
    match source {
        Source::Liked => format!("{API}/me/tracks?limit={PAGE}&offset={start}&{MARKET}"),
        Source::Recent => format!("{API}/me/player/recently-played?limit={PAGE}"),
        Source::Top => format!("{API}/me/top/tracks?limit={PAGE}&time_range=short_term"),
        Source::TopYear => format!("{API}/me/top/tracks?limit={PAGE}&time_range=long_term"),
        Source::Search(query) => search_url(query, "track", start),
        // Spotify removed the list of top songs. A search gives the best known ones first.
        Source::Artist { name, .. } => {
            let query = format!("artist:\"{}\"", name.replace('"', " "));
            search_url(&query, "track", start)
        }
        Source::Playlist(id) => {
            format!("{API}/playlists/{id}/items?limit={PAGE}&offset={start}&{MARKET}")
        }
        Source::Album(id) => {
            format!("{API}/albums/{id}/tracks?limit={PAGE}&offset={start}&{MARKET}")
        }
    }
}

fn search_url(query: &str, types: &str, start: usize) -> String {
    let q = form_urlencoded::Serializer::new(String::new())
        .append_pair("q", query)
        .append_pair("type", types)
        .finish();
    format!("{API}/search?{q}&limit={SEARCH_PAGE}&offset={start}")
}

fn cards_url(cards: &Cards, start: usize) -> String {
    match cards {
        Cards::Artists(query) => search_url(query, "artist", start),
        Cards::Albums(query) => search_url(query, "album", start),
        Cards::Playlists(query) => search_url(query, "playlist", start),
        Cards::By(id, group) => {
            let groups = match group {
                Group::Albums => "album",
                Group::Singles => "single",
                Group::AppearsOn => "appears_on,compilation",
            };
            format!(
                "{API}/artists/{id}/albums?include_groups={groups}&limit={SEARCH_PAGE}&offset={start}&{MARKET}"
            )
        }
    }
}

/// Without a best match from Spotify: the artist with exactly this name, else the first song.
fn top(query: &str, body: &Value, me: &str) -> Option<Top> {
    let best = &body["best_match"]["items"][0];
    let best = match best["type"].as_str() {
        Some("track") => song(best).map(Top::Song),
        Some("artist") => artist(best).map(|a| Top::Card(Card::Artist(a))),
        Some("album") => album(best).map(|s| Top::Card(Card::Set(s))),
        Some("playlist") => set(Kind::Playlists, best, me).map(|s| Top::Card(Card::Set(s))),
        _ => None,
    };
    best.or_else(|| {
        let mut artists = artists_of(&body["artists"]).into_iter();
        let same = artists.find(|a| a.name.to_lowercase() == query.to_lowercase());
        same.map(|a| Top::Card(Card::Artist(a)))
    })
    .or_else(|| songs(&body["tracks"]).next().map(Top::Song))
}

fn songs(page: &Value) -> impl Iterator<Item = Song> + '_ {
    let items = page["items"].as_array().into_iter().flatten();
    items.enumerate().filter_map(|(place, item)| {
        // Playlists wrap songs in `item`, Liked Songs and history in `track`.
        let inner = ["item", "track"].iter().map(|k| &item[*k]);
        let found = song(inner.into_iter().find(|v| v.is_object()).unwrap_or(item))?;
        Some(Song { place, ..found })
    })
}

fn set(kind: Kind, value: &Value, me: &str) -> Option<Set> {
    if kind == Kind::Albums {
        return album(&value["album"]);
    }
    let owner = value["owner"]["display_name"].as_str().unwrap_or("");
    let about = format!("Playlist • {owner}");
    let owned = value["owner"]["id"].as_str() == Some(me);
    Some(Set {
        source: Source::Playlist(value["id"].as_str()?.into()),
        uri: Some(value["uri"].as_str()?.into()),
        title: value["name"].as_str()?.into(),
        about,
        cover: image_url(&value["images"], 200),
        owned,
        editable: owned || value["collaborative"] == true,
        by: Vec::new(),
        detail: String::new(),
    })
}

/// Also for the album the player tells about, which has only a link, name and images.
pub fn album(value: &Value) -> Option<Set> {
    let word = match value["album_type"].as_str() {
        Some("single") => "Single",
        Some("compilation") => "Compilation",
        _ => "Album",
    };
    let with = |text: &str| match text {
        "" => word.to_string(),
        text => format!("{word} • {text}"),
    };
    let year = value["release_date"].as_str().and_then(|d| d.get(..4));
    Some(Set {
        source: Source::Album(id_of(value)?),
        uri: Some(value["uri"].as_str()?.into()),
        title: value["name"].as_str()?.into(),
        about: with(&artists(value).unwrap_or_default()),
        cover: image_url(&value["images"], 200),
        owned: false,
        editable: false,
        by: artist_links(value),
        detail: with(year.unwrap_or("")),
    })
}

/// The player gives links such as `spotify:artist:x` instead of IDs.
fn id_of(value: &Value) -> Option<String> {
    let uri = || value["uri"].as_str()?.rsplit(':').next();
    value["id"].as_str().or_else(uri).map(Into::into)
}

fn artist(value: &Value) -> Option<Artist> {
    Some(Artist {
        id: id_of(value)?,
        name: value["name"].as_str()?.into(),
        picture: image_url(&value["images"], 200),
    })
}

pub fn artist_links(value: &Value) -> Vec<Artist> {
    let all = value["artists"].as_array().into_iter().flatten();
    all.filter_map(artist).collect()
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
        kept: value["linked_from"]["uri"]
            .as_str()
            .or(value["uri"].as_str())?
            .into(),
        place: 0,
        by: artist_links(value),
        album: album(&value["album"]),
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

impl CardList {
    pub fn can_load(&self) -> bool {
        !self.loading && !self.failed && !self.done
    }

    /// Adds a page of an answer from Spotify.
    fn take(&mut self, cards: &Cards, body: &Value, me: &str) {
        let page = match cards {
            Cards::Artists(_) => &body["artists"],
            Cards::Albums(_) => &body["albums"],
            Cards::Playlists(_) => &body["playlists"],
            Cards::By(..) => body,
        };
        let items = page["items"].as_array().map_or(&[][..], Vec::as_slice);
        self.cards.extend(items.iter().filter_map(|v| match cards {
            Cards::Artists(_) => artist(v).map(Card::Artist),
            Cards::Albums(_) => album(v).map(Card::Set),
            Cards::Playlists(_) => set(Kind::Playlists, v, me).map(Card::Set),
            // On the page of the artist the year says more than the name.
            Cards::By(..) => album(v).map(|s| {
                Card::Set(Set {
                    about: s.detail.clone(),
                    ..s
                })
            }),
        }));
        self.next += items.len();
        let last = !matches!(cards, Cards::By(..)) && self.next + SEARCH_PAGE > SEARCH_LAST;
        self.done = last || items.is_empty() || page["next"].is_null();
    }
}

impl List {
    /// Adds a page of an answer from Spotify.
    fn take(&mut self, source: &Source, body: &Value) {
        let page = match source {
            Source::Search(_) | Source::Artist { .. } => &body["tracks"],
            _ => body,
        };
        let count = page["items"].as_array().map_or(0, Vec::len);
        for mut song in songs(page) {
            song.place += self.next;
            let wanted = match source {
                // The history holds a song once per play.
                Source::Recent => !self.songs.iter().any(|s| s.uri == song.uri),
                // The search also finds others with a similar name.
                Source::Artist { id, .. } => song.by.iter().any(|a| a.id == *id),
                _ => true,
            };
            if wanted {
                self.songs.push(song);
            }
        }
        self.next += count;
        self.done = match source {
            Source::Recent | Source::Top | Source::TopYear => true,
            // Enough for the short list on the page of the artist.
            Source::Artist { .. } if self.songs.len() >= 10 || self.next >= 30 => true,
            Source::Search(_) if self.next + SEARCH_PAGE > SEARCH_LAST => true,
            _ => count == 0 || page["next"].is_null(),
        };
    }

    /// Takes a song out, and closes the gaps.
    pub fn remove(&mut self, kept: &str) {
        let gone: Vec<_> = self.songs.iter().filter(|s| s.kept == kept).collect();
        let gone: Vec<_> = gone.iter().map(|s| s.place).collect();
        self.songs.retain(|s| s.kept != kept);
        for song in &mut self.songs {
            song.place -= gone.iter().filter(|g| **g < song.place).count();
        }
        self.next = self.next.saturating_sub(gone.len());
    }

    /// Moves the song at one place in front of the song at another place, as Spotify does.
    pub fn shift(&mut self, from: usize, before: usize) {
        for song in &mut self.songs {
            let at = song.place;
            song.place = match at {
                _ if at == from && before > from => before - 1,
                _ if at == from => before,
                _ if at > from && at < before => at - 1,
                _ if at >= before && at < from => at + 1,
                _ => at,
            };
        }
        self.songs.sort_by_key(|s| s.place);
    }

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
        let found = set(Kind::Playlists, &playlist, "x").unwrap();
        assert_eq!(found.source, Source::Playlist("p".into()));
        assert_eq!((found.about.as_str(), found.cover), ("Playlist • Me", None));
        let album = json!({ "album": { "id": "a", "uri": "spotify:album:a", "name": "LP",
            "artists": [{ "name": "X" }], "images": [{ "url": "c", "width": 300 }] } });
        let found = set(Kind::Albums, &album, "x").unwrap();
        assert_eq!(
            (found.about.as_str(), found.cover.as_deref()),
            ("Album • X", Some("c"))
        );
        assert!(set(Kind::Playlists, &Value::Null, "x").is_none());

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
        let page = json!({ "items": [{ "id": "a", "name": "A", "images": [] }, null] });
        assert_eq!(artists_of(&page).len(), 1);
    }

    fn found() -> Value {
        let artist = json!({ "id": "i", "uri": "spotify:artist:i", "type": "artist", "name": "Queen",
            "images": [{ "url": "face", "width": 300 }] });
        let album = json!({ "id": "l", "uri": "spotify:album:l", "type": "album", "name": "LP",
            "album_type": "single", "release_date": "1975-10-31", "artists": [artist], "images": [] });
        let mut mine = track("spotify:track:m");
        mine["artists"] = json!([artist]);
        mine["album"] = album.clone();
        json!({
            "tracks": { "items": [track("spotify:track:o"), mine], "next": "more" },
            "artists": { "items": [artist], "next": null },
            "albums": { "items": [album], "next": "more" },
            "playlists": { "items": [null], "next": null },
        })
    }

    #[test]
    fn reads_search_results() {
        let mut body = found();
        let cards = |cards: Cards, body: &Value| {
            let mut list = CardList::default();
            list.take(&cards, body, "me");
            list
        };
        let artists = cards(Cards::Artists("q".into()), &body);
        let Card::Artist(queen) = &artists.cards[0] else {
            panic!("not an artist")
        };
        assert_eq!((queen.id.as_str(), artists.done), ("i", true));
        let albums = cards(Cards::Albums("q".into()), &body);
        let Card::Set(single) = &albums.cards[0] else {
            panic!("not an album")
        };
        assert_eq!(
            (single.about.as_str(), single.detail.as_str(), albums.done),
            ("Single • Queen", "Single • 1975", false)
        );
        assert!(cards(Cards::Playlists("q".into()), &body).cards.is_empty());
        let by = cards(Cards::By("i".into(), Group::Albums), &body["albums"]);
        assert!(matches!(&by.cards[0], Card::Set(s) if s.about == "Single • 1975"));

        // Songs of the artist, without others that only sound alike.
        let mut list = List::default();
        let source = Source::Artist {
            id: "i".into(),
            name: "Queen".into(),
        };
        list.take(&source, &body);
        assert_eq!((list.songs.len(), list.next, list.done), (1, 2, false));
        assert!(list.songs[0].album.is_some());

        let is_song =
            |top: Option<Top>, uri: &str| matches!(top, Some(Top::Song(s)) if s.uri == uri);
        assert!(matches!(
            top("queen", &body, "me"),
            Some(Top::Card(Card::Artist(_)))
        ));
        assert!(is_song(top("other", &body, "me"), "spotify:track:o"));
        body["best_match"] = json!({ "items": [body["tracks"]["items"][1]] });
        body["best_match"]["items"][0]["type"] = "track".into();
        assert!(is_song(top("queen", &body, "me"), "spotify:track:m"));
        assert!(top("q", &Value::Null, "me").is_none());
    }

    #[test]
    fn search_urls() {
        let songs = Source::Artist {
            id: "i".into(),
            name: "A \"B\" & C".into(),
        };
        assert_eq!(
            songs_url(&songs, 10),
            format!("{API}/search?q=artist%3A%22A++B++%26+C%22&type=track&limit=10&offset=10")
        );
        let singles = Cards::By("i".into(), Group::Singles);
        assert!(
            cards_url(&singles, 0).contains("/artists/i/albums?include_groups=single&limit=10")
        );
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
    fn knows_own_playlists() {
        let playlist = |owner: &str, together: bool| {
            let value = json!({ "id": "p", "uri": "u", "name": "Mix", "collaborative": together,
                "owner": { "id": owner, "display_name": "Me" } });
            let found = set(Kind::Playlists, &value, "me").unwrap();
            (found.owned, found.editable)
        };
        assert_eq!(playlist("me", false), (true, true));
        assert_eq!(playlist("you", false), (false, false));
        assert_eq!(playlist("you", true), (false, true));
    }

    /// Letters are songs. The dot is an entry that cannot be shown.
    fn list(text: &str) -> List {
        let entry = |c: char| match c {
            '.' => Value::Null,
            c => json!({ "item": track(&c.to_string()) }),
        };
        let page = json!({ "items": text.chars().map(entry).collect::<Vec<_>>() });
        List {
            songs: songs(&page).collect(),
            next: text.len(),
            ..Default::default()
        }
    }

    fn places(list: &List) -> Vec<(&str, usize)> {
        let songs = list.songs.iter();
        songs.map(|s| (s.kept.as_str(), s.place)).collect()
    }

    #[test]
    fn removes_and_moves_like_spotify() {
        let mut found = list("ab.ac");
        found.remove("a");
        assert_eq!(places(&found), [("b", 0), ("c", 2)]);
        assert_eq!(found.next, 3);

        let all = "a.bcd";
        for from in 0..all.len() {
            for before in 0..=all.len() {
                let mut found = list(all);
                found.shift(from, before);
                let mut letters: Vec<char> = all.chars().collect();
                let one = letters.remove(from);
                letters.insert(if before > from { before - 1 } else { before }, one);
                let expect = list(&letters.iter().collect::<String>());
                assert_eq!(places(&found), places(&expect), "{from} {before}");
            }
        }
    }

    #[test]
    fn keeps_the_copy_of_the_playlist() {
        let mut other = track("played");
        other["linked_from"] = json!({ "uri": "kept" });
        let found = song(&other).unwrap();
        assert_eq!(
            (found.uri.as_str(), found.kept.as_str()),
            ("played", "kept")
        );
    }

    fn edits() -> Vec<Edit> {
        let (id, song) = ("p".to_string(), "s".to_string());
        vec![
            Edit::Create {
                name: "N".into(),
                song: None,
            },
            Edit::Rename {
                id: id.clone(),
                name: "N".into(),
            },
            Edit::Add {
                id: id.clone(),
                title: "N".into(),
                song: song.clone(),
            },
            Edit::Remove {
                id: id.clone(),
                song,
            },
            Edit::Move {
                id,
                from: 3,
                before: 0,
            },
        ]
    }

    #[test]
    fn edit_calls() {
        let calls: Vec<_> = edits().iter().map(Edit::call).collect();
        let expect = [
            (
                "POST",
                "/me/playlists",
                json!({ "name": "N", "public": false }),
            ),
            ("PUT", "/playlists/p", json!({ "name": "N" })),
            ("POST", "/playlists/p/items", json!({ "uris": ["s"] })),
            (
                "DELETE",
                "/playlists/p/items",
                json!({ "items": [{ "uri": "s" }] }),
            ),
            (
                "PUT",
                "/playlists/p/items",
                json!({ "range_start": 3, "insert_before": 0, "range_length": 1 }),
            ),
        ];
        for (call, (method, path, body)) in calls.into_iter().zip(expect) {
            assert_eq!(call, (method, format!("{API}{path}"), body));
        }
    }

    #[test]
    fn library_urls() {
        assert_eq!(
            library_url("/contains", "spotify:track:a"),
            "https://api.spotify.com/v1/me/library/contains?uris=spotify%3Atrack%3Aa"
        );
    }

    #[test]
    fn repeat_urls() {
        assert_eq!(
            repeat_url("dev 1", true),
            "https://api.spotify.com/v1/me/player/repeat?state=track&device_id=dev+1"
        );
        assert_eq!(
            repeat_url("dev 1", false),
            "https://api.spotify.com/v1/me/player/repeat?state=off&device_id=dev+1"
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
        for edit in edits() {
            let (method, url, body) = edit.call();
            let answer = send(&agent(), method, &url, "Bearer x", &body).unwrap();
            assert_eq!(answer.status().as_u16(), 401, "{edit:?}");
        }
    }
}
