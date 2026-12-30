//! Spotify login (OAuth with PKCE, so no client secret) and the saved login.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
};

/// Public by design. It only names the app.
pub const CLIENT_ID: &str = "965c43cac5294658bcc0f77aca2a1a82";
pub const REDIRECT: &str = "http://127.0.0.1:8898/callback";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
/// `streaming` and the two `user-read` scopes are required by the web player.
const SCOPES: &str = "streaming user-read-email user-read-private user-library-read user-modify-playback-state \
     playlist-read-private playlist-read-collaborative user-read-recently-played user-top-read";
/// Needed to add songs to Liked Songs. Logins from before the heart button lack it.
const SAVE_SCOPE: &str = "user-library-modify";
/// Needed to change playlists. Logins from before the menus lack it.
const EDIT_SCOPE: &str = "playlist-modify-public playlist-modify-private";

pub struct Pending {
    verifier: String,
    state: String,
}

pub struct Token {
    pub access: String,
    expires: Instant,
    /// Has every permission in `SCOPES`.
    pub complete: bool,
    /// May add and remove Liked Songs.
    pub can_save: bool,
    /// May change playlists.
    pub can_edit: bool,
}

impl Token {
    pub fn is_fresh(&self) -> bool {
        self.expires > Instant::now() + Duration::from_secs(60)
    }
}

pub enum Failure {
    /// Spotify no longer accepts the login. The user must log in again.
    LoginEnded,
    Other(String),
}

/// Returns the page to open, and what is needed to finish the login.
pub fn begin() -> (String, Pending) {
    let pending = Pending {
        verifier: random_text(),
        state: random_text(),
    };
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", CLIENT_ID)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge(&pending.verifier))
        .append_pair("state", &pending.state)
        .append_pair("scope", &format!("{SCOPES} {SAVE_SCOPE} {EDIT_SCOPE}"))
        .finish();
    (
        format!("https://accounts.spotify.com/authorize?{query}"),
        pending,
    )
}

/// Reads the code from the callback. The state must match the login we started.
pub fn code_from(query: &str, pending: &Pending) -> Result<String, String> {
    let get = |name: &str| {
        form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if get("state").as_deref() != Some(&pending.state) {
        return Err("Login answer did not match. Try again".into());
    }
    get("code").ok_or_else(|| {
        format!(
            "Login failed: {}",
            get("error").unwrap_or_else(|| "no code".into())
        )
    })
}

pub fn finish(agent: &ureq::Agent, code: &str, pending: &Pending) -> Result<Token, Failure> {
    request(
        agent,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", CLIENT_ID),
            ("code_verifier", &pending.verifier),
        ],
    )
}

pub fn refresh(agent: &ureq::Agent, refresh_token: &str) -> Result<Token, Failure> {
    request(
        agent,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", CLIENT_ID),
        ],
    )
}

fn request(agent: &ureq::Agent, form: &[(&str, &str)]) -> Result<Token, Failure> {
    let other = |e: ureq::Error| Failure::Other(format!("Cannot reach Spotify: {e}"));
    let mut answer = agent
        .post(TOKEN_URL)
        .send_form(form.iter().copied())
        .map_err(other)?;
    let body: Value = answer.body_mut().read_json().map_err(other)?;
    if body["error"] == "invalid_grant" {
        return Err(Failure::LoginEnded);
    }
    let Some(access) = body["access_token"].as_str() else {
        let why = body["error_description"].as_str().unwrap_or("no token");
        return Err(Failure::Other(format!("Login failed: {why}")));
    };
    // Spotify may send a new refresh token. The old one can then stop working.
    if let Some(refresh) = body["refresh_token"].as_str() {
        save(refresh).map_err(|e| Failure::Other(format!("Could not save login: {e}")))?;
    }
    let seconds = body["expires_in"].as_u64().unwrap_or(3600);
    let granted = body["scope"].as_str().unwrap_or("");
    Ok(Token {
        access: access.into(),
        expires: Instant::now() + Duration::from_secs(seconds),
        complete: has_all(SCOPES, granted),
        can_save: has_all(SAVE_SCOPE, granted),
        can_edit: has_all(EDIT_SCOPE, granted),
    })
}

fn has_all(scopes: &str, granted: &str) -> bool {
    scopes
        .split_whitespace()
        .all(|wanted| granted.split_whitespace().any(|g| g == wanted))
}

fn random_text() -> String {
    let mut bytes = [0u8; 48];
    getrandom::fill(&mut bytes).expect("Windows random numbers work");
    URL_SAFE_NO_PAD.encode(bytes)
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("SpotifyLauncher")
}

fn login_file() -> PathBuf {
    data_dir().join("login.bin")
}

fn save(refresh_token: &str) -> Result<(), String> {
    let secret = protect(refresh_token.as_bytes()).map_err(|e| e.message())?;
    std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    std::fs::write(login_file(), secret).map_err(|e| e.to_string())
}

pub fn load() -> Option<String> {
    let plain = unprotect(&std::fs::read(login_file()).ok()?).ok()?;
    String::from_utf8(plain).ok()
}

pub fn forget() {
    let _ = std::fs::remove_file(login_file());
}

/// Encrypts with the Windows account, so other users cannot read it.
fn protect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&blob(data), None, None, None, None, 0, &mut out)?;
        Ok(take(out))
    }
}

fn unprotect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&blob(data), None, None, None, None, 0, &mut out)?;
        Ok(take(out))
    }
}

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    unsafe {
        let copy = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData as _)));
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_the_standard_example() {
        // From RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn notices_an_old_login() {
        assert!(has_all(SCOPES, SCOPES));
        assert!(!has_all(SCOPES, "streaming user-library-read"));
        assert!(!has_all(SAVE_SCOPE, SCOPES));
        assert!(!has_all(EDIT_SCOPE, "playlist-modify-public"));
    }

    #[test]
    fn callback_needs_the_right_state() {
        let pending = Pending {
            verifier: "v".into(),
            state: "good".into(),
        };
        assert_eq!(code_from("code=a%2Fb&state=good", &pending).unwrap(), "a/b");
        assert!(code_from("code=abc&state=bad", &pending).is_err());
        assert!(code_from("code=abc", &pending).is_err());
        let refused = code_from("error=access_denied&state=good", &pending);
        assert!(refused.unwrap_err().contains("access_denied"));
    }

    #[test]
    fn saved_login_is_encrypted_and_readable() {
        let secret = protect(b"my refresh token").unwrap();
        assert!(!secret.windows(7).any(|w| w == b"refresh"));
        assert_eq!(unprotect(&secret).unwrap(), b"my refresh token");
    }
}
