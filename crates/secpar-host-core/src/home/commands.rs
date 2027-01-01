//! What the app on this computer asks for. Answers that say no are answers too: the pipe on
//! Windows passes on no error texts.
use super::Home;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Instant;

/// Bytes of a backup in one answer or question.
pub const PART: usize = 192 << 10;
const MOST: usize = 512 << 20;
/// A backup on its way out or in.
static OUT: Mutex<Option<(Instant, Vec<u8>)>> = Mutex::new(None);
static IN: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn told(done: Result<super::View, String>) -> Value {
    match done {
        Ok(view) => json!(view),
        Err(note) => json!({ "error": note }),
    }
}

/// None when `cmd` is about something else.
pub async fn command(home: &Home, cmd: &str, args: &Value) -> Option<Value> {
    Some(match cmd {
        "home_state" => {
            // Fetched or given up on a while ago: it holds everyone's accounts.
            let mut out = OUT.lock().unwrap();
            if out.as_ref().is_some_and(|(at, _)| at.elapsed().as_secs() > 120) { *out = None; }
            json!(home.view())
        }
        "home_start" => told(home.start(args["name"].as_str().map(str::to_owned)).await),
        "home_stop" => told(home.stop().await),
        "home_signups" => json!(home.set_signups(args["on"].as_bool() == Some(true))),
        "home_backup" => match home.backup().await {
            Ok(bytes) => {
                let size = bytes.len();
                *OUT.lock().unwrap() = Some((Instant::now(), bytes));
                json!({ "size": size })
            }
            Err(note) => json!({ "error": note }),
        },
        "home_backup_part" => {
            let mut out = OUT.lock().unwrap();
            let at = args["at"].as_u64().unwrap_or(0) as usize;
            let Some((when, bytes)) = out.as_mut() else { return Some(json!({ "error": "Try again." })) };
            *when = Instant::now();
            let part = bytes.get(at..(at + PART).min(bytes.len())).unwrap_or_default();
            let (text, last) = (B64.encode(part), at + PART >= bytes.len());
            if last { *out = None; }
            json!({ "part": text })
        }
        "home_restore_part" => {
            let mut all = IN.lock().unwrap();
            let at = args["at"].as_u64().unwrap_or(0) as usize;
            if at == 0 { all.clear(); }
            match args["part"].as_str().and_then(|p| B64.decode(p).ok()) {
                Some(part) if at == all.len() && at + part.len() <= MOST => { all.extend_from_slice(&part); json!({ "ok": true }) }
                _ => { *all = Vec::new(); json!({ "error": "Try again." }) }
            }
        }
        "home_restore" => {
            let bytes = std::mem::take(&mut *IN.lock().unwrap());
            told(home.restore(bytes).await)
        }
        _ => return None,
    })
}
