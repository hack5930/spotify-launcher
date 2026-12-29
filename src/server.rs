//! Tiny local web server: the login answer and the page with Spotify's web player.
//! It listens only on this computer and never serves a token.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

pub const ADDRESS: &str = "127.0.0.1:8898";
const PAGE: &str = include_str!("player.html");
const DONE: &str = "<!doctype html><meta charset=utf-8><title>Spotify Launcher</title>\
<body style='font:20px sans-serif;background:#0e0e10;color:#fff;text-align:center;padding-top:20vh'>\
You can close this tab and go back to Spotify Launcher.";

pub fn start(on_callback: impl Fn(String) + Send + Sync + 'static) -> std::io::Result<()> {
    serve(TcpListener::bind(ADDRESS)?, on_callback);
    Ok(())
}

fn serve(listener: TcpListener, on_callback: impl Fn(String) + Send + Sync + 'static) {
    let on_callback = Arc::new(on_callback);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let on_callback = on_callback.clone();
            std::thread::spawn(move || {
                let _ = answer(stream, &*on_callback);
            });
        }
    });
}

fn answer(mut stream: TcpStream, on_callback: &dyn Fn(String)) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?.take(16 * 1024));
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut header = String::new();
    while reader.read_line(&mut header)? > 2 {
        header.clear();
    }

    let mut parts = first.split_whitespace();
    let (method, target) = (parts.next(), parts.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (status, body) = match (method, path) {
        (Some("GET"), "/player") => ("200 OK", PAGE),
        (Some("GET"), "/callback") => {
            on_callback(query.to_string());
            ("200 OK", DONE)
        }
        _ => ("404 Not Found", "Not found"),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn get(address: std::net::SocketAddr, target: &str) -> String {
        let mut stream = TcpStream::connect(address).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn serves_player_and_callback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, rx) = channel();
        serve(listener, move |q| tx.send(q).unwrap());
        assert!(get(address, "/player").contains("spotify-player.js"));
        assert!(get(address, "/other").starts_with("HTTP/1.1 404"));
        assert!(get(address, "/callback?code=1&state=2").starts_with("HTTP/1.1 200"));
        assert_eq!(rx.recv().unwrap(), "code=1&state=2");
    }
}
