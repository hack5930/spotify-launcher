//! Lyrics from LRCLIB (lrclib.net), a free and open lyrics library.
//! It gets the title, artist and length of the song. Nothing about the user.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use eframe::egui;
use serde_json::Value;

const API: &str = "https://lrclib.net/api";
/// Another recording with nearly the same length still has fitting times.
const CLOSE: f64 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub at: Duration,
    pub text: String,
}

#[derive(Debug, PartialEq)]
pub enum Lyrics {
    Loading,
    Synced(Vec<Line>),
    /// Text without times.
    Plain(Vec<String>),
    Instrumental,
    Missing,
    Failed(String),
}

#[derive(Clone)]
pub struct Wanted {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub length: Duration,
}

pub struct Library {
    kept: HashMap<String, Arc<Lyrics>>,
    wanted: Sender<Wanted>,
    loaded: Receiver<(String, Lyrics)>,
}

impl Library {
    pub fn new(ctx: egui::Context) -> Self {
        let (wanted, requests) = channel::<Wanted>();
        let (tx, loaded) = channel();
        std::thread::spawn(move || {
            let agent = crate::api::agent();
            while let Ok(first) = requests.recv() {
                // After fast skipping, only the newest song matters.
                let mut song = first;
                for newer in requests.try_iter() {
                    let _ = tx.send((song.uri, Lyrics::Failed("Skipped".into())));
                    song = newer;
                }
                let lyrics = find(&agent, &song).unwrap_or_else(Lyrics::Failed);
                if tx.send((song.uri, lyrics)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Self {
            kept: HashMap::new(),
            wanted,
            loaded,
        }
    }

    /// Returns what is known now. Asks for the lyrics the first time.
    pub fn get(&mut self, song: impl FnOnce() -> Wanted, uri: &str) -> Arc<Lyrics> {
        for (uri, lyrics) in self.loaded.try_iter() {
            self.kept.insert(uri, Arc::new(lyrics));
        }
        if !self.kept.contains_key(uri) {
            self.kept.insert(uri.into(), Arc::new(Lyrics::Loading));
            let _ = self.wanted.send(song());
        }
        self.kept[uri].clone()
    }

    pub fn retry(&mut self, uri: &str) {
        self.kept.remove(uri);
    }
}

fn find(agent: &ureq::Agent, song: &Wanted) -> Result<Lyrics, String> {
    let seconds = song.length.as_secs_f64().round().to_string();
    let exact = ask(
        agent,
        "get",
        &[
            ("track_name", &song.title),
            ("artist_name", &song.artist),
            ("duration", &seconds),
        ],
    )?;
    let first = exact.as_ref().map_or(Lyrics::Missing, read);
    if matches!(first, Lyrics::Synced(_) | Lyrics::Instrumental) {
        return Ok(first);
    }
    let results = ask(
        agent,
        "search",
        &[
            ("track_name", short_title(&song.title)),
            ("artist_name", &song.artist),
        ],
    )?;
    let best = results.map_or(Lyrics::Missing, |r| pick(&r, song.length.as_secs_f64()));
    Ok(match (&first, &best) {
        (Lyrics::Plain(_), Lyrics::Plain(_) | Lyrics::Missing) => first,
        _ => best,
    })
}

fn ask(agent: &ureq::Agent, path: &str, query: &[(&str, &str)]) -> Result<Option<Value>, String> {
    let offline = |e: ureq::Error| format!("Cannot reach LRCLIB: {e}");
    let mut answer = agent
        .get(format!("{API}/{path}"))
        .header("User-Agent", "SpotifyLauncher")
        .query_pairs(query.iter().copied())
        .call()
        .map_err(offline)?;
    match answer.status().as_u16() {
        200 => answer.body_mut().read_json().map(Some).map_err(offline),
        404 => Ok(None),
        status => Err(format!("LRCLIB error {status}")),
    }
}

/// Timed lyrics from a version of the same length, else text without times.
fn pick(results: &Value, seconds: f64) -> Lyrics {
    let mut entries: Vec<_> = results.as_array().into_iter().flatten().collect();
    let gap = |v: &Value| (v["duration"].as_f64().unwrap_or(f64::MAX) - seconds).abs();
    entries.sort_by(|a, b| gap(a).total_cmp(&gap(b)));
    let timed = entries
        .iter()
        .filter(|v| gap(v) <= CLOSE)
        .map(|v| read(v))
        .find(|l| matches!(l, Lyrics::Synced(_)));
    timed
        .or_else(|| {
            entries.iter().find_map(|v| {
                let plain = plain(v);
                (!plain.is_empty()).then_some(Lyrics::Plain(plain))
            })
        })
        .unwrap_or(Lyrics::Missing)
}

fn read(entry: &Value) -> Lyrics {
    let lines = parse(entry["syncedLyrics"].as_str().unwrap_or(""));
    if !lines.is_empty() {
        return Lyrics::Synced(lines);
    }
    let plain = plain(entry);
    if !plain.is_empty() {
        return Lyrics::Plain(plain);
    }
    if entry["instrumental"] == true {
        Lyrics::Instrumental
    } else {
        Lyrics::Missing
    }
}

fn plain(entry: &Value) -> Vec<String> {
    let text = entry["plainLyrics"].as_str().unwrap_or("").trim();
    if text.is_empty() {
        return Vec::new();
    }
    text.lines().map(|l| l.trim().to_string()).collect()
}

/// Reads LRC text: `[01:02.50] words`. One line may have more than one time.
fn parse(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some((stamp, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some(at) = time(stamp) else { break };
            times.push(at);
            rest = after.trim_start();
        }
        lines.extend(times.into_iter().map(|at| Line {
            at,
            text: rest.to_string(),
        }));
    }
    lines.sort_by_key(|l| l.at);
    if lines.iter().all(|l| l.text.is_empty()) {
        lines.clear();
    }
    lines
}

fn time(stamp: &str) -> Option<Duration> {
    let (minutes, seconds) = stamp.split_once(':')?;
    let minutes: u32 = minutes.trim().parse().ok()?;
    let seconds: f64 = seconds.trim().replace(':', ".").parse().ok()?;
    Duration::try_from_secs_f64(minutes as f64 * 60.0 + seconds).ok()
}

/// Drops endings such as ` - Remastered 2011` and ` (feat. X)`.
fn short_title(title: &str) -> &str {
    let lower = title.to_ascii_lowercase();
    let cut = [" - ", " (feat", " (with ", " [feat"]
        .iter()
        .filter_map(|mark| lower.find(mark))
        .filter(|&at| at > 0)
        .min();
    title[..cut.unwrap_or(title.len())].trim()
}

/// The line being sung now. `None` before the first one.
pub fn current(lines: &[Line], position: Duration) -> Option<usize> {
    lines.partition_point(|l| l.at <= position).checked_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    #[test]
    fn parses_timed_text() {
        let lines = parse("[ar:Someone]\n[00:10.50] b\n[00:01.00][01:00.00]a\n[00:20.00]\njunk");
        let short: Vec<_> = lines.iter().map(|l| (l.at, l.text.as_str())).collect();
        assert_eq!(
            short,
            [
                (secs(1.0), "a"),
                (secs(10.5), "b"),
                (secs(20.0), ""),
                (secs(60.0), "a")
            ]
        );
        assert!(parse("[-1:00] x\n[aa:bb] y").is_empty());
    }

    #[test]
    fn finds_the_current_line() {
        let lines = parse("[00:01.00]a\n[00:05.00]b");
        assert_eq!(current(&lines, secs(0.5)), None);
        assert_eq!(current(&lines, secs(1.0)), Some(0));
        assert_eq!(current(&lines, secs(99.0)), Some(1));
    }

    #[test]
    fn picks_timed_lyrics_only_for_the_same_length() {
        let far =
            json!({ "duration": 300.0, "syncedLyrics": "[00:01.00]far", "plainLyrics": "far" });
        let near =
            json!({ "duration": 201.0, "syncedLyrics": "[00:01.00]near", "plainLyrics": "near" });
        assert!(
            matches!(pick(&json!([far, near]), 200.0), Lyrics::Synced(l) if l[0].text == "near")
        );
        assert_eq!(
            pick(&json!([far]), 200.0),
            Lyrics::Plain(vec!["far".into()])
        );
        assert_eq!(pick(&json!([]), 200.0), Lyrics::Missing);
    }

    #[test]
    fn shortens_titles() {
        assert_eq!(short_title("Song - Remastered 2011"), "Song");
        assert_eq!(short_title("Żółć (Feat. X)"), "Żółć");
        assert_eq!(short_title("Plain (Live)"), "Plain (Live)");
    }

    #[test]
    #[ignore = "needs internet"]
    fn finds_real_lyrics() {
        let song = Wanted {
            uri: String::new(),
            title: "Love Me".into(),
            artist: "Lil Wayne".into(),
            length: Duration::from_secs(255),
        };
        assert!(matches!(find(&crate::api::agent(), &song), Ok(Lyrics::Synced(l)) if l.len() > 20));
    }
}
