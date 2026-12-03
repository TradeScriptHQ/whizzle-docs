//! Live co-editing (Whizzle TS-769): the open document mirrored in a shared Yjs document
//! (`wordcraft-live`), which the host page keeps in step with everyone else's over its socket.
//!
//! The host starts it with the live document's state (`live.start`), applies others' changes as
//! they come (`live.apply`) and takes this editor's changes, made by every command that changes
//! the document, with its selection as positions that keep their place (`live.take`). Undo and
//! Redo undo this editor's own changes only, never another's. Others' selections, as the host
//! hears them, are drawn in their colours (`live.peers`).

use serde_json::{Value, json};
use wordcraft_doc::Pos;
use wordcraft_live::LiveDoc;

use super::Session;
use crate::doc_state::Selection;

/// Someone else editing the document: their name, colour and selection, resolved to positions
/// in this document as it is now.
#[derive(Debug, Clone, PartialEq)]
pub struct LivePeer {
    pub id: String,
    pub name: String,
    /// `rrggbb`.
    pub color: [u8; 3],
    pub anchor: Option<Pos>,
    pub head: Option<Pos>,
    /// Their selection as the host sent it, kept so it is resolved again after each change.
    cursors: (Option<Vec<u8>>, Option<Vec<u8>>),
}

pub(crate) struct LiveSession {
    doc: LiveDoc,
    /// Changes to send, oldest first.
    outbox: Vec<Vec<u8>>,
    peers: Vec<LivePeer>,
    /// The host's clock, for grouping typing into undo steps.
    now: u64,
}

impl Session {
    /// Starts editing live: the document becomes the live document's (`state`, written as
    /// `client_id`), and every change from now on is shared.
    pub fn live_start(&mut self, client_id: u64, state: &[u8]) -> Result<(), String> {
        let doc = LiveDoc::join(state, client_id).map_err(|error| error.to_string())?;
        self.set_document(doc.document().clone());
        // The live document is the document now; what it saves is the server's to save.
        self.dirty = false;
        self.live = Some(Box::new(LiveSession { doc, outbox: Vec::new(), peers: Vec::new(), now: 0 }));
        Ok(())
    }

    /// Stops editing live: the document stays as it is.
    pub fn live_stop(&mut self) {
        self.live = None;
    }

    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// Applies another's change, keeping this editor's selection where it was in the text.
    /// Answers whether the document changed.
    pub fn live_apply(&mut self, update: &[u8], now: u64) -> Result<bool, String> {
        let Some(live) = self.live.as_mut() else { return Err("the document isn't live".into()) };
        live.now = live.now.max(now);
        let anchor = live.doc.cursor(&self.sel.anchor);
        let head = live.doc.cursor(&self.sel.focus);
        if !live.doc.apply(update).map_err(|error| error.to_string())? {
            return Ok(false);
        }
        let now = live.doc.document();
        let anchor = anchor.and_then(|cursor| live.doc.resolve(&cursor)).unwrap_or_else(|| now.clamp(&self.sel.anchor));
        let head = head.and_then(|cursor| live.doc.resolve(&cursor)).unwrap_or_else(|| now.clamp(&self.sel.focus));
        self.doc = now.clone();
        self.sel = Selection { anchor, focus: head };
        self.resolve_peers();
        self.note_body_replaced();
        self.touch();
        Ok(true)
    }

    /// After a command: a change to the document is shared.
    pub(crate) fn live_after_command(&mut self) {
        let Some(live) = self.live.as_mut() else { return };
        if live.doc.document().same_content(&self.doc) {
            return;
        }
        match live.doc.commit(&self.doc, live.now) {
            Ok(Some(update)) => live.outbox.push(update),
            Ok(None) => {}
            Err(error) => log::warn!("a change couldn't be shared: {error}"),
        }
        self.dirty = false;
    }

    /// Undoes (or redoes) this editor's last change, never another's. Answers whether there was one.
    pub(crate) fn live_step(&mut self, redo: bool) -> bool {
        let Some(live) = self.live.as_mut() else { return false };
        let stepped = if redo { live.doc.redo(live.now) } else { live.doc.undo(live.now) };
        match stepped {
            Ok(Some(update)) => {
                live.outbox.push(update);
                self.doc = live.doc.document().clone();
                self.sel = Selection::caret(self.doc.clamp(&self.sel.focus));
                self.resolve_peers();
                self.note_body_replaced();
                self.touch();
                true
            }
            Ok(None) => false,
            Err(error) => {
                log::warn!("undo couldn't be shared: {error}");
                false
            }
        }
    }

    pub(crate) fn live_can_step(&self, redo: bool) -> Option<bool> {
        self.live.as_ref().map(|live| if redo { live.doc.can_redo() } else { live.doc.can_undo() })
    }

    /// The changes made since the last take, and this editor's selection as positions that keep
    /// their place (to show others).
    pub fn live_take(&mut self, now: u64) -> Value {
        let Some(live) = self.live.as_mut() else { return json!({ "live": false }) };
        live.now = live.now.max(now);
        let updates: Vec<String> = live.outbox.drain(..).map(|update| base64_of(&update)).collect();
        let anchor = live.doc.cursor(&self.sel.anchor).map(|cursor| base64_of(&cursor));
        let head = live.doc.cursor(&self.sel.focus).map(|cursor| base64_of(&cursor));
        json!({ "live": true, "updates": updates, "anchor": anchor, "head": head })
    }

    /// Who else is editing and where: replaces the list.
    pub fn live_set_peers(&mut self, peers: Vec<(String, String, [u8; 3], Option<Vec<u8>>, Option<Vec<u8>>)>) {
        let Some(live) = self.live.as_mut() else { return };
        live.peers = peers.into_iter().map(|(id, name, color, anchor, head)| LivePeer { id, name, color, anchor: None, head: None, cursors: (anchor, head) }).collect();
        self.resolve_peers();
    }

    /// Others' selections, resolved in the document as it is now.
    pub fn live_peers(&self) -> &[LivePeer] {
        self.live.as_ref().map_or(&[], |live| live.peers.as_slice())
    }

    fn resolve_peers(&mut self) {
        let Some(live) = self.live.as_mut() else { return };
        let LiveSession { doc, peers, .. } = &mut **live;
        for peer in peers.iter_mut() {
            peer.anchor = peer.cursors.0.as_deref().and_then(|cursor| doc.resolve(cursor));
            peer.head = peer.cursors.1.as_deref().and_then(|cursor| doc.resolve(cursor));
        }
    }
}

fn base64_of(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Bytes a host sent as base64.
pub(crate) fn from_base64(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use serde_json::{Value, json};
    use wordcraft_doc::{Document, StoryRef};

    use crate::Session;

    fn run(s: &mut Session, id: &str, v: Value) -> Value {
        s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
    }

    fn take(s: &mut Session, now: u64) -> Vec<String> {
        let taken = run(s, "live.take", json!({ "now": now }));
        taken["updates"].as_array().unwrap().iter().map(|update| update.as_str().unwrap().to_owned()).collect()
    }

    fn give(s: &mut Session, updates: &[String]) {
        for update in updates {
            run(s, "live.apply", json!({ "update": update, "now": 1 }));
        }
    }

    fn text(s: &Session) -> String {
        s.doc.plain_text(StoryRef::Body)
    }

    #[test]
    fn two_editors_type_share_their_changes_and_undo_only_their_own() {
        let server = wordcraft_live::LiveDoc::create(&Document::from_text("shared"), 1).unwrap();
        let state = super::base64_of(&server.state());
        let (mut ann, mut bob) = (Session::new(Document::new()), Session::new(Document::new()));
        run(&mut ann, "live.start", json!({ "clientId": 10, "state": state }));
        run(&mut bob, "live.start", json!({ "clientId": 11, "state": state }));
        assert_eq!(text(&ann), "shared");

        run(&mut ann, "caret.docEnd", json!({}));
        run(&mut ann, "text.insert", json!({ "text": " ann" }));
        run(&mut bob, "caret.docStart", json!({}));
        run(&mut bob, "text.insert", json!({ "text": "bob " }));
        let (from_ann, from_bob) = (take(&mut ann, 10), take(&mut bob, 10));
        assert!(!from_ann.is_empty() && !from_bob.is_empty());
        give(&mut ann, &from_bob);
        give(&mut bob, &from_ann);
        assert_eq!(text(&ann), "bob shared ann");
        assert_eq!(text(&bob), "bob shared ann");
        assert!(!ann.dirty, "the server saves a live document");

        // Bob's caret stayed where he typed, though Ann's words came in.
        assert_eq!(bob.sel.focus.off, 4);

        run(&mut ann, "edit.undo", json!({}));
        assert_eq!(text(&ann), "bob shared");
        give(&mut bob, &take(&mut ann, 20_000));
        assert_eq!(text(&bob), "bob shared");

        // A peer's caret resolves in this document.
        let cursor = run(&mut bob, "live.take", json!({ "now": 1 }))["head"].as_str().unwrap().to_owned();
        run(&mut ann, "live.peers", json!({ "peers": [{ "id": "bob", "name": "Bob", "color": "#2a9d8f", "head": cursor }] }));
        let peer = &ann.live_peers()[0];
        assert_eq!((peer.name.as_str(), peer.color), ("Bob", [0x2a, 0x9d, 0x8f]));
        assert_eq!(peer.head.as_ref().unwrap().off, 4);
    }
}
