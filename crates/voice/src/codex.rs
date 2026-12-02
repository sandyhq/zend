//! Transcription through the ChatGPT backend with the Codex login.
//!
//! The login is read, never written: Codex's own `$CODEX_HOME/auth.json` and pi's
//! `$PI_CODING_AGENT_DIR/auth.json` (the other tools refresh their tokens; this module
//! only picks the newest unexpired one). The request mirrors sandy's
//! `transcribeCodexVoice`: multipart `file`, `model`, `prompt` to
//! `/backend-api/transcribe`, the ChatGPT headers, and one retry with the Cloudflare cookies
//! when chatgpt.com answers with a challenge.
//!
//! [Client::transcribe] blocks: call it from a plain thread, not from inside a
//! tokio runtime (it drives its own small runtime and would panic there).
//! An access token is never printed, logged or put into an error.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const TRANSCRIBE_URL: &str = "https://chatgpt.com/backend-api/transcribe";
pub const URL_ENV: &str = "ZEND_CODEX_TRANSCRIBE_URL";
pub const MODEL: &str = "gpt-transcribe";
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const CLAIMS: &str = "https://api.openai.com/auth";

// ---- login ----------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthSource {
    Codex,
    Pi,
}

#[derive(Clone)]
pub struct CodexAuth {
    pub access_token: String,
    pub account_id: String,
    pub expires_at: Option<SystemTime>,
    pub source: AuthSource,
}
impl fmt::Debug for CodexAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexAuth")
            .field("access_token", &"<redacted>")
            .field("account_id", &self.account_id)
            .field("expires_at", &self.expires_at)
            .field("source", &self.source)
            .finish()
    }
}

/// The two `auth.json` files. Injectable so tests never touch the real login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthPaths {
    pub codex: PathBuf,
    pub pi: PathBuf,
}
impl AuthPaths {
    /// `$CODEX_HOME` (default ~/.codex) and `$PI_CODING_AGENT_DIR` (default ~/.pi/agent).
    pub fn from_env() -> Self {
        Self::resolve(
            std::env::var_os("CODEX_HOME"),
            std::env::var_os("PI_CODING_AGENT_DIR"),
            std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")),
        )
    }
    /// An unset or empty variable counts as unset.
    pub fn resolve(
        codex_home: Option<OsString>,
        pi_dir: Option<OsString>,
        home: Option<OsString>,
    ) -> Self {
        let set = |v: Option<OsString>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = set(home).unwrap_or_default();
        Self {
            codex: set(codex_home).unwrap_or_else(|| home.join(".codex")).join("auth.json"),
            pi: set(pi_dir).unwrap_or_else(|| home.join(".pi").join("agent")).join("auth.json"),
        }
    }
}

/// The unexpired login with the latest expiry, from Codex or pi; `LoggedOut` when none.
pub fn load_auth() -> Result<CodexAuth, CodexError> {
    load_auth_from(&AuthPaths::from_env(), SystemTime::now())
}

pub fn load_auth_from(paths: &AuthPaths, now: SystemTime) -> Result<CodexAuth, CodexError> {
    [read_codex(&paths.codex), read_pi(&paths.pi)]
        .into_iter()
        .flatten()
        .filter(|a| a.expires_at.is_none_or(|e| e > now))
        // Latest expiry wins; a known expiry beats an unknown one; a tie keeps Codex (first).
        .reduce(|best, next| if next.expires_at > best.expires_at { next } else { best })
        .ok_or(CodexError::LoggedOut)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty())
}
fn read_codex(path: &Path) -> Option<CodexAuth> {
    let json = read_json(path)?;
    let tokens = json.get("tokens")?;
    let token = text(tokens, "access_token")?;
    let account_id = text(tokens, "account_id").map(str::to_owned).or_else(|| claim_account(token))?;
    Some(CodexAuth {
        access_token: token.to_owned(),
        account_id,
        expires_at: jwt_exp(token),
        source: AuthSource::Codex,
    })
}
fn read_pi(path: &Path) -> Option<CodexAuth> {
    let json = read_json(path)?;
    let entry = json.get("openai-codex")?;
    let token = text(entry, "access")?;
    let account_id = text(entry, "accountId").map(str::to_owned).or_else(|| claim_account(token))?;
    let expires_at = entry
        .get("expires")
        .and_then(Value::as_u64)
        .map(|ms| UNIX_EPOCH + Duration::from_millis(ms))
        .or_else(|| jwt_exp(token));
    Some(CodexAuth {
        access_token: token.to_owned(),
        account_id,
        expires_at,
        source: AuthSource::Pi,
    })
}

fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    let (mut buf, mut bits, mut out) = (0u32, 0u32, Vec::new());
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}
fn jwt_claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&b64url_decode(token.split('.').nth(1)?)?).ok()
}
fn jwt_exp(token: &str) -> Option<SystemTime> {
    Some(UNIX_EPOCH + Duration::from_secs(jwt_claims(token)?.get("exp")?.as_u64()?))
}
fn claim_account(token: &str) -> Option<String> {
    text(jwt_claims(token)?.get(CLAIMS)?, "chatgpt_account_id").map(str::to_owned)
}
fn claim_fedramp(token: &str) -> bool {
    jwt_claims(token)
        .and_then(|c| c.get(CLAIMS)?.get("chatgpt_account_is_fedramp")?.as_bool())
        .unwrap_or(false)
}

// ---- errors ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexError {
    /// No unexpired login in either file.
    LoggedOut,
    /// 401 or 403: the server refused the token.
    Unauthorized,
    /// 429 with a usage-limit body: waiting a few seconds will not help.
    Quota,
    /// Any other 429.
    RateLimited,
    /// Cloudflare answered with a challenge, also after one retry with its cookies.
    Challenge,
    Timeout,
    Network(String),
    /// Any other status, with the server's message (no token in it).
    Server(u16, String),
}
impl CodexError {
    /// Worth trying again soon: Timeout, Network, RateLimited, Server 5xx.
    pub fn retryable(&self) -> bool {
        matches!(self, Self::Timeout | Self::Network(_) | Self::RateLimited)
            || matches!(self, Self::Server(code, _) if (500..600).contains(code))
    }
}
impl fmt::Display for CodexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoggedOut => write!(f, "not logged in to Codex: run `codex login`"),
            Self::Unauthorized => write!(f, "the Codex login was refused: run `codex login` again"),
            Self::Quota => write!(f, "the Codex usage limit is reached"),
            Self::RateLimited => write!(f, "Codex is rate limiting requests: try again shortly"),
            Self::Challenge => write!(f, "chatgpt.com answered with a Cloudflare challenge"),
            Self::Timeout => write!(f, "the Codex transcription timed out"),
            Self::Network(m) => write!(f, "network error: {m}"),
            Self::Server(code, m) if m.is_empty() => write!(f, "Codex transcription failed with HTTP {code}"),
            Self::Server(code, m) => write!(f, "Codex transcription failed with HTTP {code}: {m}"),
        }
    }
}
impl std::error::Error for CodexError {}

// ---- wav ------------------------------------------------------------------

/// A 16-bit mono PCM WAV file.
pub fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

// ---- client ---------------------------------------------------------------

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("zend-codex-http")
            .enable_all()
            .build()
            .expect("codex http runtime")
    })
}

/// Cloudflare cookies chatgpt.com sets on a challenge; sandy keeps the same list.
fn cloudflare_cookie(name: &str) -> bool {
    matches!(
        name,
        "__cf_bm" | "__cflb" | "__cfruid" | "__cfseq" | "__cfwaitingroom" | "_cfuvid" | "cf_clearance" | "cf_ob_info" | "cf_use_ob"
    ) || name.starts_with("cf_chl_")
}

pub struct Client {
    url: String,
    http: reqwest::Client,
    cookies: Mutex<BTreeMap<String, String>>,
}
impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}
impl Client {
    /// `$ZEND_CODEX_TRANSCRIBE_URL` when set, else chatgpt.com.
    pub fn new() -> Self {
        Self::with_url(
            std::env::var(URL_ENV)
                .ok()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| TRANSCRIBE_URL.to_owned()),
        )
    }
    pub fn with_url(url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("zend-voice/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("codex http client");
        Self { url: url.into(), http, cookies: Mutex::new(BTreeMap::new()) }
    }

    /// One request; `timeout` covers it all, with the Cloudflare retry.
    pub fn transcribe(
        &self,
        auth: &CodexAuth,
        wav: Vec<u8>,
        prompt: Option<&str>,
        timeout: Duration,
    ) -> Result<String, CodexError> {
        self.transcribe_detailed(auth, wav, prompt, timeout).1
    }

    /// As [Client::transcribe], plus the HTTP status of the last answer (None: no answer).
    pub fn transcribe_detailed(
        &self,
        auth: &CodexAuth,
        wav: Vec<u8>,
        prompt: Option<&str>,
        timeout: Duration,
    ) -> (Option<u16>, Result<String, CodexError>) {
        let (content_type, body) = multipart(&wav, prompt);
        drop(wav);
        runtime().block_on(async {
            let status = Mutex::new(None);
            match tokio::time::timeout(timeout, self.run(auth, &content_type, body, &status)).await {
                Ok(result) => (*status.lock().unwrap(), result),
                Err(_) => (*status.lock().unwrap(), Err(CodexError::Timeout)),
            }
        })
    }

    async fn run(
        &self,
        auth: &CodexAuth,
        content_type: &str,
        body: Vec<u8>,
        last_status: &Mutex<Option<u16>>,
    ) -> Result<String, CodexError> {
        let fedramp = claim_fedramp(&auth.access_token);
        for attempt in 0..2 {
            let mut request = self
                .http
                .post(&self.url)
                .bearer_auth(&auth.access_token)
                .header("chatgpt-account-id", &auth.account_id)
                .header("originator", "zend")
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body.clone());
            if fedramp {
                request = request.header("X-OpenAI-Fedramp", "true");
            }
            if let Some(cookie) = self.cookie_header() {
                request = request.header(reqwest::header::COOKIE, cookie);
            }
            let response = request.send().await.map_err(network)?;
            let status = response.status().as_u16();
            *last_status.lock().unwrap() = Some(status);
            let headers = response.headers().clone();
            self.store_cookies(&headers);
            let challenge = status == 403
                && headers
                    .get("cf-mitigated")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.eq_ignore_ascii_case("challenge"));
            if challenge {
                if attempt == 0 {
                    continue;
                }
                return Err(CodexError::Challenge);
            }
            let html = headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("text/html"));
            let bytes = response.bytes().await.map_err(network)?;
            if bytes.len() > MAX_RESPONSE_BYTES {
                return Err(CodexError::Server(status, "response too large".into()));
            }
            return classify(status, html, &String::from_utf8_lossy(&bytes));
        }
        Err(CodexError::Challenge)
    }

    fn cookie_header(&self) -> Option<String> {
        let jar = self.cookies.lock().unwrap();
        (!jar.is_empty()).then(|| jar.values().cloned().collect::<Vec<_>>().join("; "))
    }
    fn store_cookies(&self, headers: &reqwest::header::HeaderMap) {
        let mut jar = self.cookies.lock().unwrap();
        for value in headers.get_all(reqwest::header::SET_COOKIE) {
            let Ok(value) = value.to_str() else { continue };
            let pair = value.split(';').next().unwrap_or("").trim();
            if let Some((name, _)) = pair.split_once('=')
                && cloudflare_cookie(name.trim())
            {
                jar.insert(name.trim().to_owned(), pair.to_owned());
            }
        }
    }
}

fn network(e: reqwest::Error) -> CodexError {
    if e.is_timeout() {
        return CodexError::Timeout;
    }
    let e = e.without_url();
    let mut message = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        message.push_str(": ");
        message.push_str(&s.to_string());
        source = s.source();
    }
    CodexError::Network(message)
}

fn classify(status: u16, html: bool, body: &str) -> Result<String, CodexError> {
    match status {
        200..=299 => match serde_json::from_str::<Value>(body) {
            // An empty transcript (silence) is a result, not an error.
            Ok(v) => v
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| CodexError::Server(status, "the response had no text".into())),
            Err(_) => Err(CodexError::Server(status, "the response was not valid JSON".into())),
        },
        401 | 403 => Err(CodexError::Unauthorized),
        429 => {
            let lower = body.to_ascii_lowercase();
            let quota = !html
                && ["usage_limit", "insufficient_quota", "usage limit", "quota"].iter().any(|k| lower.contains(k));
            Err(if quota { CodexError::Quota } else { CodexError::RateLimited })
        }
        _ => Err(CodexError::Server(status, if html { String::new() } else { error_detail(body) })),
    }
}

fn error_detail(body: &str) -> String {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let message = serde_json::from_str::<Value>(&flat).ok().and_then(|v| {
        let err = v.get("error");
        err.and_then(|e| text(e, "message"))
            .or_else(|| text(&v, "detail"))
            .or_else(|| text(&v, "message"))
            .or_else(|| err.and_then(Value::as_str))
            .map(str::to_owned)
    });
    message.unwrap_or(flat).chars().take(300).collect()
}

fn multipart(wav: &[u8], prompt: Option<&str>) -> (String, Vec<u8>) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let boundary = format!("zend-voice-{:016x}{:04x}", nanos, COUNTER.fetch_add(1, Ordering::Relaxed));
    let mut body = Vec::with_capacity(wav.len() + 512);
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    };
    field("model", MODEL);
    if let Some(prompt) = prompt {
        field("prompt", prompt);
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::Arc,
        thread,
    };

    // ---- mock server ----

    struct Reply {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: &'static str,
        delay: Duration,
    }
    fn reply(status: u16, body: &'static str) -> Reply {
        Reply { status, headers: vec![("Content-Type", "application/json")], body, delay: Duration::ZERO }
    }
    struct Seen {
        head: String,
        body: Vec<u8>,
    }
    struct Mock {
        url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }
    /// Answers the next requests, one reply each, then stops listening.
    fn mock(replies: Vec<Reply>) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/backend-api/transcribe", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for reply in replies {
                let Ok((mut sock, _)) = listener.accept() else { return };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let split = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match sock.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..split]).to_string();
                let length = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                while buf.len() < split + length {
                    match sock.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                log.lock().unwrap().push(Seen { head, body: buf[split..].to_vec() });
                thread::sleep(reply.delay);
                let mut out = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n", reply.status, reply.body.len());
                for (k, v) in &reply.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                out.push_str(reply.body);
                let _ = sock.write_all(out.as_bytes());
            }
        });
        Mock { url, seen }
    }

    fn auth() -> CodexAuth {
        CodexAuth {
            access_token: "secret-token-value".into(),
            account_id: "acct-1".into(),
            expires_at: None,
            source: AuthSource::Codex,
        }
    }
    fn run(mock: &Mock, prompt: Option<&str>) -> Result<String, CodexError> {
        Client::with_url(&mock.url).transcribe(&auth(), wav(&[0, 1, -1], 16_000), prompt, Duration::from_secs(5))
    }

    // ---- request and status mapping ----

    #[test]
    fn ok_returns_text() {
        let m = mock(vec![reply(200, r#"{"text":"hello there","asset_pointer":"x"}"#)]);
        assert_eq!(run(&m, None).as_deref(), Ok("hello there"));
    }

    #[test]
    fn empty_transcript_is_ok() {
        let m = mock(vec![reply(200, r#"{"text":""}"#)]);
        assert_eq!(run(&m, None).as_deref(), Ok(""));
    }

    #[test]
    fn multipart_fields_and_headers() {
        let m = mock(vec![reply(200, r#"{"text":"x"}"#)]);
        run(&m, Some("names: Zend, Parakeet")).unwrap();
        let seen = m.seen.lock().unwrap();
        let head = seen[0].head.to_ascii_lowercase();
        assert!(head.starts_with("post /backend-api/transcribe "), "{head}");
        assert!(head.contains("authorization: bearer secret-token-value"), "{head}");
        assert!(head.contains("chatgpt-account-id: acct-1"), "{head}");
        assert!(head.contains("originator: zend"), "{head}");
        assert!(head.contains("user-agent: zend-voice/"), "{head}");
        assert!(head.contains("content-type: multipart/form-data; boundary="), "{head}");
        let body = String::from_utf8_lossy(&seen[0].body);
        assert!(body.contains("name=\"model\"\r\n\r\ngpt-transcribe\r\n"), "{body}");
        assert!(body.contains("name=\"prompt\"\r\n\r\nnames: Zend, Parakeet\r\n"), "{body}");
        assert!(
            body.contains("name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF"),
            "{body}"
        );
        assert!(body.trim_end().ends_with("--"), "closing boundary");
    }

    #[test]
    fn no_prompt_field_without_prompt() {
        let m = mock(vec![reply(200, r#"{"text":"x"}"#)]);
        run(&m, None).unwrap();
        let body = String::from_utf8_lossy(&m.seen.lock().unwrap()[0].body).to_string();
        assert!(!body.contains("name=\"prompt\""), "{body}");
    }

    #[test]
    fn unauthorized_on_401_and_403() {
        for status in [401, 403] {
            let m = mock(vec![reply(status, r#"{"detail":"nope"}"#)]);
            assert_eq!(run(&m, None), Err(CodexError::Unauthorized), "{status}");
        }
        // A 403 that is an HTML page without the challenge header is still a refusal.
        let m = mock(vec![Reply { headers: vec![("Content-Type", "text/html")], ..reply(403, "<html></html>") }]);
        assert_eq!(run(&m, None), Err(CodexError::Unauthorized));
    }

    #[test]
    fn quota_and_rate_limit_are_told_apart() {
        let m = mock(vec![reply(429, r#"{"error":{"type":"usage_limit_reached","resets_in_seconds":3600}}"#)]);
        assert_eq!(run(&m, None), Err(CodexError::Quota));
        let m = mock(vec![reply(429, r#"{"error":{"message":"Too many requests"}}"#)]);
        assert_eq!(run(&m, None), Err(CodexError::RateLimited));
        let m = mock(vec![reply(429, "")]);
        assert_eq!(run(&m, None), Err(CodexError::RateLimited));
    }

    #[test]
    fn server_errors_carry_status_and_message() {
        let m = mock(vec![reply(503, r#"{"error":{"message":"overloaded"}}"#)]);
        let e = run(&m, None).unwrap_err();
        assert_eq!(e, CodexError::Server(503, "overloaded".into()));
        assert!(e.retryable());
        let m = mock(vec![reply(400, r#"{"detail":"bad audio"}"#)]);
        let e = run(&m, None).unwrap_err();
        assert_eq!(e, CodexError::Server(400, "bad audio".into()));
        assert!(!e.retryable());
    }

    #[test]
    fn invalid_success_body_is_an_error() {
        let m = mock(vec![reply(200, "not json")]);
        assert!(matches!(run(&m, None), Err(CodexError::Server(200, _))));
        let m = mock(vec![reply(200, r#"{"other":1}"#)]);
        assert!(matches!(run(&m, None), Err(CodexError::Server(200, _))));
    }

    fn challenge(cookie: &'static str) -> Reply {
        Reply {
            headers: vec![("cf-mitigated", "challenge"), ("Content-Type", "text/html"), ("Set-Cookie", cookie)],
            ..reply(403, "<html>Just a moment</html>")
        }
    }

    #[test]
    fn challenge_is_retried_once_with_the_cookie() {
        let m = mock(vec![challenge("__cf_bm=abc; Path=/; HttpOnly"), reply(200, r#"{"text":"through"}"#)]);
        assert_eq!(run(&m, None).as_deref(), Ok("through"));
        let seen = m.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(!seen[0].head.to_ascii_lowercase().contains("cookie:"));
        assert!(seen[1].head.to_ascii_lowercase().contains("cookie: __cf_bm=abc"), "{}", seen[1].head);
    }

    #[test]
    fn challenge_twice_is_challenge() {
        let m = mock(vec![challenge("__cf_bm=abc"), challenge("__cf_bm=def")]);
        let e = run(&m, None).unwrap_err();
        assert_eq!(e, CodexError::Challenge);
        assert!(!e.retryable());
        assert_eq!(m.seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn only_cloudflare_cookies_are_kept() {
        let m = mock(vec![
            Reply {
                headers: vec![("Set-Cookie", "session=zzz"), ("Set-Cookie", "_cfuvid=u1; Path=/")],
                ..reply(500, "{}")
            },
            reply(200, r#"{"text":"x"}"#),
        ]);
        let client = Client::with_url(&m.url);
        let _ = client.transcribe(&auth(), wav(&[0], 16_000), None, Duration::from_secs(5));
        client.transcribe(&auth(), wav(&[0], 16_000), None, Duration::from_secs(5)).unwrap();
        let head = m.seen.lock().unwrap()[1].head.to_ascii_lowercase();
        assert!(head.contains("cookie: _cfuvid=u1"), "{head}");
        assert!(!head.contains("session=zzz"), "{head}");
    }

    #[test]
    fn slow_server_times_out() {
        let m = mock(vec![Reply { delay: Duration::from_secs(3), ..reply(200, r#"{"text":"late"}"#) }]);
        let e = Client::with_url(&m.url)
            .transcribe(&auth(), wav(&[0], 16_000), None, Duration::from_millis(300))
            .unwrap_err();
        assert_eq!(e, CodexError::Timeout);
        assert!(e.retryable());
    }

    #[test]
    fn refused_connection_is_network() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let e = Client::with_url(format!("http://127.0.0.1:{port}/x"))
            .transcribe(&auth(), wav(&[0], 16_000), None, Duration::from_secs(5))
            .unwrap_err();
        assert!(matches!(e, CodexError::Network(_)), "{e:?}");
        assert!(e.retryable());
    }

    #[test]
    fn detailed_reports_the_status() {
        let m = mock(vec![reply(401, "{}")]);
        let (status, result) =
            Client::with_url(&m.url).transcribe_detailed(&auth(), wav(&[0], 16_000), None, Duration::from_secs(5));
        assert_eq!((status, result), (Some(401), Err(CodexError::Unauthorized)));
    }

    #[test]
    fn retryable_table() {
        use CodexError::*;
        for e in [Timeout, Network("x".into()), RateLimited, Server(500, String::new()), Server(599, String::new())] {
            assert!(e.retryable(), "{e:?}");
        }
        for e in [LoggedOut, Unauthorized, Quota, Challenge, Server(400, String::new()), Server(404, String::new())] {
            assert!(!e.retryable(), "{e:?}");
        }
    }

    #[test]
    fn display_names_codex_login() {
        assert!(CodexError::LoggedOut.to_string().contains("codex login"));
        assert!(CodexError::Unauthorized.to_string().contains("codex login"));
        assert!(!CodexError::Quota.to_string().contains("codex login"));
    }

    #[test]
    fn debug_hides_the_token() {
        let shown = format!("{:?}", auth());
        assert!(!shown.contains("secret-token-value"), "{shown}");
        assert!(shown.contains("acct-1"));
    }

    #[test]
    fn wav_header_and_samples() {
        let w = wav(&[1, -2, 300], 16_000);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 36 + 6);
        assert_eq!(u16::from_le_bytes(w[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(w[22..24].try_into().unwrap()), 1); // mono
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(w[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(w[34..36].try_into().unwrap()), 16);
        assert_eq!(&w[36..40], b"data");
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 6);
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes(w[46..48].try_into().unwrap()), -2);
    }

    // ---- auth selection ----

    fn b64url(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..=c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }
    fn jwt(exp: u64, account: Option<&str>, fedramp: bool) -> String {
        let claims = serde_json::json!({
            "exp": exp,
            CLAIMS: {"chatgpt_account_id": account, "chatgpt_account_is_fedramp": fedramp},
        });
        format!("{}.{}.sig", b64url(b"{\"alg\":\"none\"}"), b64url(claims.to_string().as_bytes()))
    }
    fn secs(t: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(t)
    }
    const NOW: u64 = 1_000_000;

    struct Files {
        dir: tempfile::TempDir,
    }
    impl Files {
        fn new() -> Self {
            Self { dir: tempfile::tempdir().unwrap() }
        }
        fn paths(&self) -> AuthPaths {
            AuthPaths { codex: self.dir.path().join("codex.json"), pi: self.dir.path().join("pi.json") }
        }
        fn codex(&self, token: &str, account: Option<&str>) {
            let mut tokens = serde_json::json!({"access_token": token});
            if let Some(a) = account {
                tokens["account_id"] = a.into();
            }
            std::fs::write(self.paths().codex, serde_json::json!({"tokens": tokens}).to_string()).unwrap();
        }
        fn pi(&self, token: &str, expires_ms: Option<u64>, account: &str) {
            let mut e = serde_json::json!({"type":"oauth","access":token,"refresh":"r","accountId":account});
            if let Some(ms) = expires_ms {
                e["expires"] = ms.into();
            }
            std::fs::write(self.paths().pi, serde_json::json!({"openai-codex": e}).to_string()).unwrap();
        }
        fn load(&self) -> Result<CodexAuth, CodexError> {
            load_auth_from(&self.paths(), secs(NOW))
        }
    }

    #[test]
    fn auth_missing_files_is_logged_out() {
        assert_eq!(Files::new().load().unwrap_err(), CodexError::LoggedOut);
    }

    #[test]
    fn auth_codex_only() {
        let f = Files::new();
        f.codex(&jwt(NOW + 100, None, false), Some("acct-c"));
        let a = f.load().unwrap();
        assert_eq!((a.source, a.account_id.as_str(), a.expires_at), (AuthSource::Codex, "acct-c", Some(secs(NOW + 100))));
    }

    #[test]
    fn auth_account_id_falls_back_to_the_token_claim() {
        let f = Files::new();
        f.codex(&jwt(NOW + 100, Some("acct-claim"), false), None);
        assert_eq!(f.load().unwrap().account_id, "acct-claim");
    }

    #[test]
    fn auth_pi_only_reads_milliseconds() {
        let f = Files::new();
        f.pi("pi-token", Some((NOW + 50) * 1000), "acct-p");
        let a = f.load().unwrap();
        assert_eq!((a.source, a.access_token.as_str(), a.expires_at), (AuthSource::Pi, "pi-token", Some(secs(NOW + 50))));
    }

    #[test]
    fn auth_expired_is_skipped() {
        let f = Files::new();
        f.codex(&jwt(NOW - 1, None, false), Some("c"));
        assert_eq!(f.load().unwrap_err(), CodexError::LoggedOut, "codex expired, pi missing");
        f.pi("pi-token", Some((NOW + 50) * 1000), "p");
        assert_eq!(f.load().unwrap().source, AuthSource::Pi, "codex expired, pi valid");
        f.pi("pi-token", Some((NOW - 5) * 1000), "p");
        assert_eq!(f.load().unwrap_err(), CodexError::LoggedOut, "both expired");
        f.pi("pi-token", Some(NOW * 1000), "p");
        assert_eq!(f.load().unwrap_err(), CodexError::LoggedOut, "expiring right now counts as expired");
    }

    #[test]
    fn auth_both_valid_takes_the_latest_expiry() {
        let f = Files::new();
        f.codex(&jwt(NOW + 100, None, false), Some("c"));
        f.pi("pi-token", Some((NOW + 200) * 1000), "p");
        assert_eq!(f.load().unwrap().source, AuthSource::Pi);
        f.pi("pi-token", Some((NOW + 50) * 1000), "p");
        assert_eq!(f.load().unwrap().source, AuthSource::Codex);
        f.pi("pi-token", Some((NOW + 100) * 1000), "p");
        assert_eq!(f.load().unwrap().source, AuthSource::Codex, "a tie keeps Codex");
    }

    #[test]
    fn auth_unknown_expiry_loses_to_a_known_one() {
        let f = Files::new();
        f.codex("not-a-jwt", Some("c"));
        assert_eq!(f.load().unwrap().source, AuthSource::Codex, "unknown expiry alone is usable");
        f.pi("pi-token", Some((NOW + 10) * 1000), "p");
        assert_eq!(f.load().unwrap().source, AuthSource::Pi);
    }

    #[test]
    fn auth_garbage_and_blank_tokens_are_logged_out() {
        let f = Files::new();
        std::fs::write(f.paths().codex, "{ not json").unwrap();
        f.pi("  ", Some((NOW + 10) * 1000), "p");
        assert_eq!(f.load().unwrap_err(), CodexError::LoggedOut);
    }

    #[test]
    fn auth_is_read_only() {
        let f = Files::new();
        f.codex(&jwt(NOW + 100, None, false), Some("c"));
        let before = std::fs::read(f.paths().codex).unwrap();
        f.load().unwrap();
        assert_eq!(std::fs::read(f.paths().codex).unwrap(), before);
        assert!(!f.paths().pi.exists());
    }

    #[test]
    fn auth_paths_from_variables() {
        let home = Some(OsString::from("/h"));
        let p = AuthPaths::resolve(None, None, home.clone());
        assert_eq!(p.codex, PathBuf::from("/h/.codex/auth.json"));
        assert_eq!(p.pi, PathBuf::from("/h/.pi/agent/auth.json"));
        let p = AuthPaths::resolve(Some("/c".into()), Some("/p".into()), home.clone());
        assert_eq!((p.codex, p.pi), (PathBuf::from("/c/auth.json"), PathBuf::from("/p/auth.json")));
        let p = AuthPaths::resolve(Some("".into()), Some("".into()), home);
        assert_eq!(p.codex, PathBuf::from("/h/.codex/auth.json"));
    }

    #[test]
    fn fedramp_claim_adds_the_header() {
        let m = mock(vec![reply(200, r#"{"text":"x"}"#)]);
        let mut a = auth();
        a.access_token = jwt(NOW, Some("a"), true);
        Client::with_url(&m.url).transcribe(&a, wav(&[0], 16_000), None, Duration::from_secs(5)).unwrap();
        assert!(m.seen.lock().unwrap()[0].head.to_ascii_lowercase().contains("x-openai-fedramp: true"));
    }
}
