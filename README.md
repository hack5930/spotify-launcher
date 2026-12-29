# Spotify Launcher

A custom Spotify launcher and player for Windows, made in Rust. It plays music by itself, so the official Spotify app doesn't need to be open.

## Features

- Home, search and library: Liked Songs, playlists and albums
- Play, pause, next, previous, seek and volume
- Timed lyrics
- Full screen view
- Liquid glass look, with a slider from clear to tinted

## Requirements

- Windows 11 (made and tested there)
- Spotify Premium
- Microsoft Edge WebView2 Runtime (included in Windows 11)
- To build: [Rust](https://rustup.rs) and Visual Studio Build Tools with the C++ workload

## Build and run

```powershell
git clone https://github.com/hack5930/spotify-launcher.git
cd spotify-launcher
cargo run --release
```

The finished program is `target\release\spotify-launcher.exe`.

### Using your own Spotify app

To run your own copy, create an app in the [Spotify developer dashboard](https://developer.spotify.com/dashboard), add `http://127.0.0.1:8898/callback` as a redirect URI, and put its Client ID in `CLIENT_ID` in `src/auth.rs`. No client secret is needed.

## Controls

| Input | Action |
| --- | --- |
| Space | Play or pause |
| F11 | Full screen on or off |
| Esc | Leave full screen |
| Mouse wheel on the time bar | Skip 5 seconds |
| Mouse wheel on the volume | Change by 5% |

## How it works

- **Window:** [egui / eframe](https://github.com/emilk/egui), with a custom GPU shader for the glass (`src/glass.wgsl`)
- **Sound:** Spotify's Web Playback SDK in a hidden WebView2
- **Music lists:** Spotify Web API
- **Lyrics:** [LRCLIB](https://lrclib.net), which receives the song's title, artist and length
- **Login:** Spotify's own login page (OAuth with PKCE). The saved login stays on your PC, encrypted with your Windows account

---

This is an unofficial personal project. It is not made or endorsed by Spotify.
