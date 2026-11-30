//! Live check of the Codex transcription client against chatgpt.com.
//!
//!   codex_transcribe <file.wav> [--bad-token]
//!
//! Prints the login's source (never the token), the HTTP status, the outcome,
//! the latency and the text. `--bad-token` sends a deliberately wrong token.
//! Exit code: 0 on a transcript, 1 on an error.
use std::{process::ExitCode, time::{Duration, Instant}};
use zend_voice::codex::{AuthSource, Client, CodexAuth, CodexError, load_auth};

fn main() -> ExitCode {
    let mut file = None;
    let mut bad = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--bad-token" => bad = true,
            _ if file.is_none() => file = Some(arg),
            _ => {
                eprintln!("usage: codex_transcribe <file.wav> [--bad-token]");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file) = file else {
        eprintln!("usage: codex_transcribe <file.wav> [--bad-token]");
        return ExitCode::from(2);
    };
    let wav = match std::fs::read(&file) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("cannot read {file}: {e}");
            return ExitCode::from(2);
        }
    };
    let auth = match (load_auth(), bad) {
        (Ok(a), false) => a,
        (Ok(a), true) => CodexAuth { access_token: "zend-voice-deliberately-bad-token".into(), ..a },
        (Err(e), true) => {
            println!("login: none ({e}); using a dummy account");
            CodexAuth {
                access_token: "zend-voice-deliberately-bad-token".into(),
                account_id: "00000000-0000-0000-0000-000000000000".into(),
                expires_at: None,
                source: AuthSource::Codex,
            }
        }
        (Err(e), false) => {
            println!("outcome: {e:?}");
            println!("error: {e}");
            return ExitCode::from(1);
        }
    };
    println!(
        "auth: {}{}",
        match auth.source {
            AuthSource::Codex => "codex (~/.codex/auth.json)",
            AuthSource::Pi => "pi (~/.pi/agent/auth.json)",
        },
        if bad { " [token replaced: --bad-token]" } else { "" }
    );
    let start = Instant::now();
    let (status, result) = Client::new().transcribe_detailed(&auth, wav, None, Duration::from_secs(60));
    let ms = start.elapsed().as_millis();
    println!("http: {}", status.map_or("no answer".into(), |s| s.to_string()));
    println!("latency_ms: {ms}");
    match result {
        Ok(text) => {
            println!("outcome: Ok");
            println!("text: {text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let name = match &e {
                CodexError::Server(c, _) => format!("Server({c})"),
                CodexError::Network(_) => "Network".into(),
                other => format!("{other:?}"),
            };
            println!("outcome: {name}");
            println!("error: {e}");
            ExitCode::from(1)
        }
    }
}
