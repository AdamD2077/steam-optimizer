//! Saving launch options and the Proton build while Steam is running.
//!
//! Steam keeps both in memory and rewrites its config file from that, so an
//! edit to the file is lost. Steam's own interface can be told to change
//! them instead, through the remote debugging channel of its built-in
//! browser: a local port that is only open when the user has switched it on
//! (a marker file in Steam's folder, read when Steam starts).
//!
//! Off unless the user turns it on in Settings: while the port is open, any
//! program on this PC can drive Steam's interface through it.

use std::collections::HashMap;
use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::config::Setting;

/// The port Steam's browser listens on once the marker file is there.
const PORT: u16 = 8080;
/// Steam reads this file's presence when it starts.
const MARKER: &str = ".cef-enable-remote-debugging";
/// The page of Steam's interface that has the `SteamClient` functions.
const CONTEXT: &str = "SharedJSContext";
const CONNECT: Duration = Duration::from_millis(400);
const ANSWER: Duration = Duration::from_secs(6);
/// How long a "can Steam be reached" answer is reused.
const PROBE_EVERY: Duration = Duration::from_secs(2);

static ENABLED: AtomicBool = AtomicBool::new(false);
static PROBE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
/// What was set through the channel, by appid: (launch options, build).
/// Steam writes its file later, so until then these are the current values.
type Pending = (Option<Option<String>>, Option<Option<String>>);
static SET: Mutex<Option<HashMap<u32, Pending>>> = Mutex::new(None);

/// Use the channel from now on, or stop using it.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    *PROBE.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

pub fn marker(steam_root: &Path) -> PathBuf {
    steam_root.join(MARKER)
}

/// Create the marker file that makes Steam open the channel at its next
/// start. Returns whether the file was created now (it may be there
/// already, for another tool).
pub fn switch_on(steam_root: &Path) -> Result<bool, String> {
    let path = marker(steam_root);
    if path.exists() {
        return Ok(false);
    }
    fs::write(&path, "").map(|()| true).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn switch_off(steam_root: &Path) -> Result<(), String> {
    let path = marker(steam_root);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Is the channel switched on in Settings and answering right now?
pub fn ready() -> bool {
    if !ENABLED.load(Ordering::Relaxed) {
        return false;
    }
    let mut probe = PROBE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, answer)) = *probe {
        if at.elapsed() < PROBE_EVERY {
            return answer;
        }
    }
    let answer = socket_address(PORT).is_ok();
    *probe = Some((Instant::now(), answer));
    answer
}

/// The address of the page with Steam's functions, from the port's list of
/// pages. Only an address on this machine and this port is accepted.
fn socket_address(port: u16) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new().timeout(CONNECT * 2).build();
    let pages: Value = agent
        .get(&format!("http://127.0.0.1:{port}/json"))
        .call()
        .map_err(|e| format!("Steam's remote control is not answering: {e}"))?
        .into_string()
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or("Steam's remote control gave an unreadable answer.")?;
    let address = pages
        .as_array()
        .into_iter()
        .flatten()
        .find(|page| page.get("title").and_then(Value::as_str) == Some(CONTEXT))
        .and_then(|page| page.get("webSocketDebuggerUrl").and_then(Value::as_str))
        .ok_or("Steam's interface is not ready yet.")?;
    let local = [format!("ws://127.0.0.1:{port}/"), format!("ws://localhost:{port}/")];
    if !local.iter().any(|prefix| address.starts_with(prefix)) {
        return Err("Steam's remote control pointed somewhere unexpected.".to_owned());
    }
    Ok(address.to_owned())
}

/// Run one expression in Steam's interface and return its value.
fn evaluate(port: u16, expression: &str) -> Result<Value, String> {
    let address = socket_address(port)?;
    let failed = |e: &dyn std::fmt::Display| format!("Talking to Steam failed: {e}");
    let stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), CONNECT)
        .map_err(|e| failed(&e))?;
    stream.set_read_timeout(Some(ANSWER)).map_err(|e| failed(&e))?;
    stream.set_write_timeout(Some(ANSWER)).map_err(|e| failed(&e))?;
    let (mut socket, _) = tungstenite::client(address.as_str(), stream).map_err(|e| failed(&e))?;
    let request = json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": { "expression": expression, "awaitPromise": true, "returnByValue": true },
    });
    socket.send(tungstenite::Message::text(request.to_string())).map_err(|e| failed(&e))?;
    let started = Instant::now();
    let answer = loop {
        if started.elapsed() > ANSWER {
            return Err("Steam did not answer in time.".to_owned());
        }
        let message = socket.read().map_err(|e| failed(&e))?;
        let Ok(text) = message.to_text() else { continue };
        let Ok(value) = serde_json::from_str::<Value>(text) else { continue };
        // Other messages on the channel are events; ours carries our id.
        if value.get("id").and_then(Value::as_u64) == Some(1) {
            break value;
        }
    };
    let _ = socket.close(None);
    let result = answer.get("result").ok_or("Steam refused the request.")?;
    if result.get("exceptionDetails").is_some() {
        return Err("Steam's interface reported an error.".to_owned());
    }
    Ok(result.pointer("/result/value").cloned().unwrap_or(Value::Null))
}

/// The script that changes one setting and reads back what Steam has then.
fn script(appid: u32, setting: Option<&Setting>) -> String {
    let text = |value: &Option<String>| Value::String(value.clone().unwrap_or_default()).to_string();
    let change = match setting {
        Some(Setting::LaunchOptions(value)) => {
            format!("SteamClient.Apps.SetAppLaunchOptions({appid}, {})", text(value))
        }
        Some(Setting::Proton(name)) => format!("SteamClient.Apps.SpecifyCompatTool({appid}, {})", text(name)),
        None => "0".to_owned(),
    };
    format!(
        "(async () => {{
  if (typeof SteamClient === 'undefined' || !SteamClient.Apps) return 'no-client';
  {change};
  await new Promise(r => setTimeout(r, 400));
  return await new Promise(resolve => {{
    let handle = null;
    const finish = v => {{ try {{ handle && handle.unregister(); }} catch (e) {{}} resolve(v); }};
    setTimeout(() => finish('timeout'), 3000);
    handle = SteamClient.Apps.RegisterForAppDetails({appid}, d =>
      finish(JSON.stringify({{ launch: d.strLaunchOptions || '', tool: d.strCompatToolName || '' }})));
  }});
}})()"
    )
}

/// What the running Steam says a game's launch options and build are, as
/// its own JSON text. Changes nothing; for checking that the channel works.
pub fn read(appid: u32) -> Result<String, String> {
    match evaluate(PORT, &script(appid, None))? {
        Value::String(text) => Ok(text),
        other => Ok(other.to_string()),
    }
}

/// Change one setting in the running Steam and check that it took it.
pub fn apply(appid: u32, setting: &Setting) -> Result<(), String> {
    apply_on(PORT, appid, setting)?;
    let mut set = SET.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = set.get_or_insert_with(HashMap::new).entry(appid).or_default();
    match setting {
        Setting::LaunchOptions(value) => entry.0 = Some(value.clone()),
        Setting::Proton(name) => entry.1 = Some(name.clone()),
    }
    Ok(())
}

fn apply_on(port: u16, appid: u32, setting: &Setting) -> Result<(), String> {
    let answer = evaluate(port, &script(appid, Some(setting)))?;
    let unconfirmed = "Steam did not confirm the change. Close Steam to save it instead.";
    let text = match answer.as_str() {
        Some("no-client") => return Err("This Steam version has no remote control for settings.".to_owned()),
        Some("timeout") | None => return Err(unconfirmed.to_owned()),
        Some(text) => text,
    };
    let now: Value = serde_json::from_str(text).map_err(|_| unconfirmed.to_owned())?;
    let (key, wanted) = match setting {
        Setting::LaunchOptions(value) => ("launch", value),
        Setting::Proton(name) => ("tool", name),
    };
    let has = now.get(key).and_then(Value::as_str).unwrap_or_default();
    if has.trim() == wanted.as_deref().unwrap_or_default().trim() {
        Ok(())
    } else {
        Err(unconfirmed.to_owned())
    }
}

/// Put what was set through the channel over what Steam's file says, which
/// Steam only catches up with later. Forgotten once Steam has closed, when
/// the file is the truth again.
pub fn overlay(appid: u32, steam_running: bool, current: &mut (Option<String>, Option<String>)) {
    let mut set = SET.lock().unwrap_or_else(PoisonError::into_inner);
    if !steam_running {
        *set = None;
        return;
    }
    if let Some((launch, proton)) = set.as_ref().and_then(|set| set.get(&appid)) {
        if let Some(launch) = launch {
            current.0 = launch.clone().filter(|value| !value.is_empty());
        }
        if let Some(proton) = proton {
            current.1 = proton.clone().filter(|value| !value.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A stand-in for Steam: lists one page, then answers one evaluation
    /// with `value`. Returns its port and what it was asked to run.
    fn fake_steam(value: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let thread = std::thread::spawn(move || {
            // The list of pages.
            let (mut http, _) = listener.accept().expect("accept");
            let mut request = [0u8; 2048];
            let _ = http.read(&mut request);
            let body = json!([
                { "title": "Steam Big Picture Mode", "webSocketDebuggerUrl": "ws://127.0.0.1:1/x" },
                { "title": CONTEXT, "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/A") },
            ])
            .to_string();
            let _ = write!(
                http,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            drop(http);
            // The evaluation.
            let (stream, _) = listener.accept().expect("accept");
            let mut socket = tungstenite::accept(stream).expect("handshake");
            let asked: Value = serde_json::from_str(socket.read().expect("read").to_text().expect("text")).expect("json");
            let event = json!({ "method": "Runtime.consoleAPICalled", "params": {} });
            socket.send(tungstenite::Message::text(event.to_string())).expect("send");
            let answer = json!({ "id": asked["id"], "result": { "result": { "type": "string", "value": value } } });
            socket.send(tungstenite::Message::text(answer.to_string())).expect("send");
            let _ = socket.read();
            asked["params"]["expression"].as_str().unwrap_or_default().to_owned()
        });
        (port, thread)
    }

    #[test]
    fn sets_launch_options_and_accepts_steams_confirmation() {
        let (port, steam) = fake_steam(r#"{"launch":"gamemoderun %command%","tool":""}"#);
        let setting = Setting::LaunchOptions(Some("gamemoderun %command%".to_owned()));
        assert_eq!(apply_on(port, 730, &setting), Ok(()));
        let ran = steam.join().expect("join");
        assert!(ran.contains(r#"SteamClient.Apps.SetAppLaunchOptions(730, "gamemoderun %command%")"#), "{ran}");
    }

    #[test]
    fn a_change_steam_did_not_take_is_an_error() {
        let (port, steam) = fake_steam(r#"{"launch":"","tool":"proton_9"}"#);
        let setting = Setting::Proton(Some("GE-Proton10-1".to_owned()));
        assert!(apply_on(port, 730, &setting).is_err());
        assert!(steam.join().expect("join").contains(r#"SpecifyCompatTool(730, "GE-Proton10-1")"#));

        let (port, steam) = fake_steam("timeout");
        assert!(apply_on(port, 730, &Setting::LaunchOptions(None)).is_err());
        let _ = steam.join();
    }

    #[test]
    fn text_is_passed_to_steam_as_data_not_code() {
        let nasty = r#""); SteamClient.Apps.Uninstall(1); (""#.to_owned();
        let script = script(7, Some(&Setting::LaunchOptions(Some(nasty))));
        assert!(script.contains(r#"SetAppLaunchOptions(7, "\"); SteamClient.Apps.Uninstall(1); (\"")"#), "{script}");
    }

    #[test]
    fn what_was_set_overlays_the_file_until_steam_closes() {
        let mut set = SET.lock().unwrap_or_else(PoisonError::into_inner);
        set.get_or_insert_with(HashMap::new).insert(4_000_000_001, (Some(Some("-novid".to_owned())), Some(None)));
        drop(set);
        let mut current = (Some("old".to_owned()), Some("proton_9".to_owned()));
        overlay(4_000_000_001, true, &mut current);
        assert_eq!(current, (Some("-novid".to_owned()), None));
        // Another game is untouched.
        let mut other = (Some("old".to_owned()), None);
        overlay(4_000_000_002, true, &mut other);
        assert_eq!(other.0.as_deref(), Some("old"));
    }

    #[test]
    fn the_marker_file_is_created_once_and_removed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert_eq!(switch_on(tmp.path()), Ok(true));
        assert_eq!(switch_on(tmp.path()), Ok(false));
        assert!(marker(tmp.path()).exists());
        assert_eq!(switch_off(tmp.path()), Ok(()));
        assert_eq!(switch_off(tmp.path()), Ok(()));
        assert!(!marker(tmp.path()).exists());
    }
}
