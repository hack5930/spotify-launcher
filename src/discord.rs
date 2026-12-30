//! Shows the current song on Discord, through the Discord app on this PC.
//! Protocol: https://docs.discord.com/developers/topics/rpc

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use serde_json::{Value, json};

/// Discord allows 5 changes in 20 seconds.
const LIMIT: usize = 5;
const LIMIT_TIME: Duration = Duration::from_secs(20);
/// How often to look for Discord when it is not running.
const RETRY: Duration = Duration::from_secs(15);
const LISTENING: u8 = 2;
/// The member list shows "Listening to" and the song title.
const SHOW_DETAILS: u8 = 2;

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;

#[derive(Clone, Debug)]
pub struct Activity {
    pub title: String,
    pub artist: String,
    pub cover: Option<String>,
    pub link: Option<String>,
    /// Unix seconds.
    pub start: u64,
    pub end: u64,
}

impl Activity {
    pub fn new(playing: &crate::player::Playing) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let start = now.saturating_sub(playing.position()).as_secs();
        let link = match playing.uri.strip_prefix("spotify:track:") {
            Some(id) => Some(format!("https://open.spotify.com/track/{id}")),
            // Songs from SoundCloud are named by their page.
            None => Some(playing.uri.clone()).filter(|uri| uri.starts_with("https://")),
        };
        Self {
            title: playing.title.clone(),
            artist: playing.artist.clone(),
            cover: playing.cover.clone(),
            link,
            start,
            end: start + playing.length.as_secs(),
        }
    }

    /// The start time moves a little with every report of the player. Only a jump counts.
    fn same(&self, other: &Self) -> bool {
        self.title == other.title
            && self.artist == other.artist
            && self.link == other.link
            && self.start.abs_diff(other.start) <= 2
    }

    fn json(&self) -> Value {
        let mut value = json!({
            "type": LISTENING,
            "status_display_type": SHOW_DETAILS,
            "details": fit(&self.title),
            "state": fit(&self.artist),
        });
        if self.end > self.start {
            value["timestamps"] = json!({ "start": self.start, "end": self.end });
        }
        if let Some(cover) = &self.cover {
            value["assets"] = json!({ "large_image": cover });
        }
        if let Some(link) = &self.link {
            value["details_url"] = link.as_str().into();
        }
        value
    }
}

/// Discord takes texts of 2 to 128 characters.
fn fit(text: &str) -> String {
    let mut text: String = text.chars().take(128).collect();
    while text.chars().count() < 2 {
        text.push('\u{200b}');
    }
    text
}

fn unchanged(a: &Option<Activity>, b: &Option<Activity>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Off,
    Connecting,
    /// Discord is not running.
    NoDiscord,
    WrongId,
    /// Connected as this Discord user.
    On(String),
    Failed(String),
}

enum Message {
    Id(Option<String>),
    Show(Option<Activity>),
}

/// The side of the window. The work happens on its own thread.
pub struct Discord {
    messages: Sender<Message>,
    status: Arc<Mutex<Status>>,
    last: Option<Activity>,
    pub id: Option<String>,
    pub on: bool,
}

impl Discord {
    pub fn start(ctx: egui::Context, id: Option<String>, on: bool) -> Self {
        let (messages, inbox) = channel();
        let status = Arc::new(Mutex::new(Status::Off));
        let worker = Worker {
            inbox,
            status: status.clone(),
            ctx,
            id: None,
            want: None,
            shown: None,
            session: None,
            sent: VecDeque::new(),
        };
        std::thread::spawn(move || worker.run());
        let discord = Self {
            messages,
            status,
            last: None,
            id,
            on,
        };
        discord.tell_id();
        discord
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn set(&mut self, id: Option<String>, on: bool) {
        self.id = id;
        self.on = on;
        self.tell_id();
    }

    fn tell_id(&self) {
        let id = self.id.clone().filter(|_| self.on);
        let _ = self.messages.send(Message::Id(id));
    }

    /// Call as often as you like. Only changes go to Discord.
    pub fn show(&mut self, activity: Option<Activity>) {
        if !unchanged(&self.last, &activity) {
            self.last = activity.clone();
            let _ = self.messages.send(Message::Show(activity));
        }
    }
}

/// An application ID is a number of 17 to 20 digits.
pub fn is_id(text: &str) -> bool {
    (17..=20).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

struct Worker {
    inbox: Receiver<Message>,
    status: Arc<Mutex<Status>>,
    ctx: egui::Context,
    id: Option<String>,
    want: Option<Activity>,
    shown: Option<Activity>,
    session: Option<Session<File>>,
    sent: VecDeque<Instant>,
}

impl Worker {
    fn run(mut self) {
        loop {
            // Without a wait there is nothing to do before the next message.
            let message = match self.step() {
                Some(wait) => self.inbox.recv_timeout(wait),
                None => self
                    .inbox
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(first) => {
                    self.take(first);
                    while let Ok(next) = self.inbox.try_recv() {
                        self.take(next);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Show(activity) => self.want = activity,
            Message::Id(id) => {
                // Closing the connection also removes the song from Discord.
                self.session = None;
                self.shown = None;
                self.report(if id.is_some() {
                    Status::Connecting
                } else {
                    Status::Off
                });
                self.id = id;
            }
        }
    }

    fn report(&self, status: Status) {
        *self.status.lock().unwrap() = status;
        self.ctx.request_repaint();
    }

    /// Does what can be done now. Returns when to try again, if there is more to do.
    fn step(&mut self) -> Option<Duration> {
        let id = self.id.clone()?;
        if self.session.is_none() {
            let opened = connect().and_then(|pipe| Session::open(pipe, &id));
            match opened {
                Ok((session, user)) => {
                    self.session = Some(session);
                    self.shown = None;
                    self.report(Status::On(user));
                }
                Err(problem) => return self.fail(problem),
            }
        }
        if unchanged(&self.shown, &self.want) {
            return None;
        }
        self.sent.retain(|at| at.elapsed() < LIMIT_TIME);
        if self.sent.len() >= LIMIT {
            return Some(LIMIT_TIME.saturating_sub(self.sent[0].elapsed()));
        }
        self.sent.push_back(Instant::now());
        match self.session.as_mut()?.show(self.want.as_ref()) {
            Ok(()) => {
                self.shown = self.want.clone();
                None
            }
            Err(problem) => self.fail(problem),
        }
    }

    fn fail(&mut self, problem: Problem) -> Option<Duration> {
        let had_session = self.session.take().is_some();
        self.shown = None;
        match problem {
            Problem::WrongId => {
                // Trying again does not help. Wait for another ID.
                self.id = None;
                self.report(Status::WrongId);
                None
            }
            Problem::Refused(why) => {
                self.report(Status::Failed(why));
                Some(RETRY)
            }
            Problem::Lost => {
                self.report(Status::NoDiscord);
                // Discord may just have restarted.
                Some(if had_session {
                    Duration::from_secs(2)
                } else {
                    RETRY
                })
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Problem {
    WrongId,
    Refused(String),
    Lost,
}

impl From<io::Error> for Problem {
    fn from(_: io::Error) -> Self {
        Self::Lost
    }
}

fn connect() -> Result<File, Problem> {
    (0..10)
        .find_map(|i| {
            File::options()
                .read(true)
                .write(true)
                .open(format!(r"\\?\pipe\discord-ipc-{i}"))
                .ok()
        })
        .ok_or(Problem::Lost)
}

struct Session<S> {
    pipe: S,
    count: u64,
}

impl<S: Read + Write> Session<S> {
    /// Returns the name of the Discord user too.
    fn open(pipe: S, id: &str) -> Result<(Self, String), Problem> {
        let mut session = Self { pipe, count: 0 };
        session.write(HANDSHAKE, &json!({ "v": 1, "client_id": id }))?;
        let ready = session.read()?;
        let user = &ready["data"]["user"];
        let name = user["global_name"].as_str().or(user["username"].as_str());
        Ok((session, name.unwrap_or("Discord").into()))
    }

    fn show(&mut self, activity: Option<&Activity>) -> Result<(), Problem> {
        self.count += 1;
        let nonce = self.count.to_string();
        self.write(
            FRAME,
            &json!({
                "cmd": "SET_ACTIVITY",
                "args": { "pid": std::process::id(), "activity": activity.map(Activity::json) },
                "nonce": nonce,
            }),
        )?;
        loop {
            let answer = self.read()?;
            if answer["nonce"] != nonce.as_str() {
                continue;
            }
            if answer["evt"] == "ERROR" {
                let why = answer["data"]["message"].as_str().unwrap_or("no details");
                return Err(Problem::Refused(why.into()));
            }
            return Ok(());
        }
    }

    fn write(&mut self, kind: u32, body: &Value) -> io::Result<()> {
        let body = body.to_string();
        let mut frame = Vec::with_capacity(8 + body.len());
        frame.extend(kind.to_le_bytes());
        frame.extend((body.len() as u32).to_le_bytes());
        frame.extend(body.as_bytes());
        self.pipe.write_all(&frame)?;
        self.pipe.flush()
    }

    fn read(&mut self) -> Result<Value, Problem> {
        loop {
            let (mut kind, mut length) = ([0; 4], [0; 4]);
            self.pipe.read_exact(&mut kind)?;
            self.pipe.read_exact(&mut length)?;
            let length = u32::from_le_bytes(length) as usize;
            if length > 1 << 20 {
                return Err(Problem::Lost);
            }
            let mut body = vec![0; length];
            self.pipe.read_exact(&mut body)?;
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            match u32::from_le_bytes(kind) {
                FRAME => return Ok(body),
                PING => self.write(PONG, &body)?,
                CLOSE if body["code"] == 4000 => return Err(Problem::WrongId),
                CLOSE => {
                    let why = body["message"].as_str().unwrap_or("closed");
                    return Err(Problem::Refused(why.into()));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the part of Discord: fixed answers, and keeps what was sent.
    struct Fake {
        answers: io::Cursor<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Read for Fake {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.answers.read(buffer)
        }
    }

    impl Write for Fake {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.sent.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn fake(answers: &[(u32, Value)]) -> Fake {
        let mut bytes = Vec::new();
        for (kind, body) in answers {
            let body = body.to_string();
            bytes.extend(kind.to_le_bytes());
            bytes.extend((body.len() as u32).to_le_bytes());
            bytes.extend(body.as_bytes());
        }
        Fake {
            answers: io::Cursor::new(bytes),
            sent: Vec::new(),
        }
    }

    fn frames(mut bytes: &[u8]) -> Vec<(u32, Value)> {
        let mut found = Vec::new();
        while !bytes.is_empty() {
            let number = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
            let end = 8 + number(&bytes[4..8]) as usize;
            let body = serde_json::from_slice(&bytes[8..end]).unwrap();
            found.push((number(&bytes[..4]), body));
            bytes = &bytes[end..];
        }
        found
    }

    fn song() -> Activity {
        Activity {
            title: "Song".into(),
            artist: "A, B".into(),
            cover: Some("https://i.scdn.co/image/x".into()),
            link: Some("https://open.spotify.com/track/t".into()),
            start: 1000,
            end: 1200,
        }
    }

    #[test]
    fn shows_and_clears_a_song() {
        let ready =
            json!({ "evt": "READY", "data": { "user": { "username": "u", "global_name": "Me" } } });
        let pipe = fake(&[
            (FRAME, ready),
            (PING, json!({ "p": 1 })),
            (FRAME, json!({ "cmd": "SET_ACTIVITY", "nonce": "1" })),
            (FRAME, json!({ "cmd": "SET_ACTIVITY", "nonce": "2" })),
        ]);
        let (mut session, user) = Session::open(pipe, "123").unwrap();
        assert_eq!(user, "Me");
        session.show(Some(&song())).unwrap();
        session.show(None).unwrap();

        let sent = frames(&session.pipe.sent);
        assert_eq!(sent[0], (HANDSHAKE, json!({ "v": 1, "client_id": "123" })));
        let activity = &sent[1].1["args"]["activity"];
        assert_eq!(activity["type"], 2);
        assert_eq!(activity["details"], "Song");
        assert_eq!(activity["state"], "A, B");
        assert_eq!(
            activity["timestamps"],
            json!({ "start": 1000, "end": 1200 })
        );
        assert_eq!(sent[2], (PONG, json!({ "p": 1 })));
        assert!(sent[3].1["args"]["activity"].is_null());
    }

    #[test]
    fn explains_refusals() {
        let wrong = fake(&[(
            CLOSE,
            json!({ "code": 4000, "message": "Invalid Client ID" }),
        )]);
        assert_eq!(Session::open(wrong, "1").err(), Some(Problem::WrongId));
        assert_eq!(Session::open(fake(&[]), "1").err(), Some(Problem::Lost));
        let error = json!({ "evt": "ERROR", "nonce": "1", "data": { "message": "bad" } });
        let pipe = fake(&[(FRAME, json!({})), (FRAME, error)]);
        let (mut session, _) = Session::open(pipe, "1").unwrap();
        let refused = session.show(Some(&song()));
        assert_eq!(refused, Err(Problem::Refused("bad".into())));
    }

    #[test]
    fn only_a_jump_is_a_change() {
        let moved = |start| Some(Activity { start, ..song() });
        assert!(unchanged(&moved(1000), &moved(1001)));
        assert!(!unchanged(&moved(1000), &moved(1030)));
        assert!(!unchanged(&moved(1000), &None));
    }

    #[test]
    fn texts_fit_the_rules_of_discord() {
        assert_eq!(fit("X").chars().count(), 2);
        assert_eq!(fit(&"ż".repeat(300)).chars().count(), 128);
        assert!(is_id("123456789012345678"));
        assert!(!is_id("1234") && !is_id("12345678901234567x"));
    }

    /// Talks to the real Discord app with an ID that does not exist. Shows nothing.
    #[test]
    #[ignore = "needs the Discord app to be running"]
    fn discord_answers() {
        let opened = Session::open(connect().unwrap(), "100000000000000001");
        assert_eq!(opened.err(), Some(Problem::WrongId));
    }
}
