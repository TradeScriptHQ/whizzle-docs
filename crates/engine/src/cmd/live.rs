//! Live co-editing commands (Whizzle TS-769), for a host page keeping the document in step with
//! everyone else's over its socket: `live.start`, `live.apply`, `live.take`, `live.peers` and
//! `live.stop`. None of them is an edit of this editor's, so none is undone or marks the document
//! unsaved; see [`crate::session::live`].

use serde_json::{Value, json};

use crate::session::live::from_base64;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

fn bytes(v: &Value, key: &str) -> Result<Vec<u8>, CmdError> {
    p::str(v, key).and_then(from_base64).ok_or_else(|| CmdError::Params(format!("`{key}` (base64) is required")))
}

fn color(text: &str) -> [u8; 3] {
    let hex = text.trim_start_matches('#');
    let part = |at: usize| hex.get(at..at + 2).and_then(|part| u8::from_str_radix(part, 16).ok()).unwrap_or(0x66);
    [part(0), part(2), part(4)]
}

fn start(s: &mut Session, v: &Value) -> CmdResult {
    let client = p::u64(v, "clientId").filter(|id| *id > 1).ok_or_else(|| CmdError::Params("`clientId` (a whole number above 1) is required".into()))?;
    s.live_start(client, &bytes(v, "state")?).map_err(CmdError::Failed)?;
    Ok(json!({ "live": true }))
}

fn apply(s: &mut Session, v: &Value) -> CmdResult {
    let changed = s.live_apply(&bytes(v, "update")?, p::u64(v, "now").unwrap_or(0)).map_err(CmdError::Failed)?;
    Ok(json!({ "changed": changed }))
}

fn peers(s: &mut Session, v: &Value) -> CmdResult {
    let list = v.get("peers").and_then(Value::as_array).ok_or_else(|| CmdError::Params("`peers` (a list) is required".into()))?;
    let peers = list
        .iter()
        .take(64)
        .filter_map(|peer| {
            let id = p::str(peer, "id")?.chars().take(64).collect();
            let name = p::str(peer, "name").unwrap_or("Someone").chars().take(80).collect();
            Some((id, name, color(p::str(peer, "color").unwrap_or("")), p::str(peer, "anchor").and_then(from_base64), p::str(peer, "head").and_then(from_base64)))
        })
        .collect();
    s.live_set_peers(peers);
    Ok(json!({ "peers": s.live_peers().len() }))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("live.start", "Edit Together", "Whizzle", start)
            .params(r#"{"clientId": n (this editor's Yjs client id, unique among everyone editing), "state": base64 (the live document's state)}"#)
            .pure(),
        CommandSpec::new("live.apply", "Another's Change", "Whizzle", apply).params(r#"{"update": base64 (a Yjs update), "now": ms}"#).pure(),
        CommandSpec::new("live.take", "Changes to Share", "Whizzle", |s, v| Ok(s.live_take(p::u64(v, "now").unwrap_or(0)))).params(r#"{"now": ms}"#).pure(),
        CommandSpec::new("live.peers", "Others Editing", "Whizzle", peers)
            .params(r##"{"peers": [{"id": string, "name": string, "color": "#rrggbb", "anchor": base64?, "head": base64?}]}"##)
            .pure(),
        CommandSpec::new("live.stop", "Stop Editing Together", "Whizzle", |s, _| {
            s.live_stop();
            Ok(json!({ "live": false }))
        })
        .pure(),
    ]
}
