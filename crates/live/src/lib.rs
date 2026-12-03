//! Live co-editing of WordCraft documents (Whizzle TS-769): a [`Document`] mirrored in a Yjs
//! (yrs) document, so the changes of several editors, and of the server, merge as in Google Docs:
//! two people typing in one paragraph both keep their words, a paragraph split while someone
//! types in it keeps their words where they typed them, and changes made offline merge when they
//! come back.
//!
//! Nothing in the editor records operations, so a change is found by comparing the document
//! before and after a command ([`LiveDoc::commit`]): blocks are shared (`Arc`) until a command
//! changes them, so only changed blocks are compared. Another editor's change ([`LiveDoc::apply`])
//! reads the story back, keeping the blocks that didn't change shared.
//!
//! The Yjs document:
//! - `body`: the body as one text (a story, below).
//! - `parts`: headers, footers, notes and text boxes by part id: `part` (its kind and box, JSON)
//!   and `story`.
//! - `meta`: every other field of the document (styles, lists, comments, settings…) as JSON by
//!   field name. Each is one value: the newer change to it wins.
//! - `media`: pictures' bytes by key.
//!
//! A story is one text, as Word's is: each paragraph's characters, with each run's formatting as
//! the attribute `c` (CharProps as JSON) and inline objects as embedded `{o: JSON}` values, then
//! its paragraph mark, an embedded `{p: true}` whose attribute `pp` holds the paragraph's
//! properties. Enter inserts a mark and joining paragraphs deletes one, so typing at the same
//! moment stays where it was typed. A table is an embedded map (`props`, `grid`, `controls`,
//! `rows` of `cells`), each cell's content a story of its own.
//!
//! Text is counted in UTF-16 units, as Yjs in a browser counts it; an embed counts one.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::props::ParaProps;
use wordcraft_doc::{Block, Blocks, Cell, CharProps, Document, InlineObject, Paragraph, Part, Path, Pos, Row, Run, SectionProps, StoryRef, Table};
use yrs::block::ClientID;
use yrs::types::Attrs;
use yrs::types::text::{Diff, YChange};
use yrs::undo::{Options as UndoOptions, UndoManager};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Array, ArrayPrelim, ArrayRef, Assoc, DeepObservable, Doc, IndexedSequence, Map, MapPrelim, MapRef, Observable, OffsetKind, Options, Origin, Out,
    ReadTxn, StateVector, StickyIndex, Subscription, Text, TextPrelim, TextRef, Transact, TransactionMut, Update,
};

/// The origin of this editor's own changes: the only ones its undo undoes.
const LOCAL: &str = "local";
/// How long typing counts as one change for undo.
const UNDO_GROUP_MS: u64 = 500;
/// Attribute of a character or object: its run's formatting.
const CHAR: &str = "c";
/// Attribute of a paragraph mark: the paragraph's properties.
const PARA: &str = "pp";

/// Why a live document couldn't be read or changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveError {
    /// An update or cursor that isn't valid Yjs.
    Update(String),
    /// The Yjs document doesn't hold a document as this crate writes one.
    Shape(String),
}

impl std::fmt::Display for LiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LiveError::Update(reason) => write!(f, "the live change can't be read: {reason}"),
            LiveError::Shape(reason) => write!(f, "the live document isn't a document: {reason}"),
        }
    }
}

impl std::error::Error for LiveError {}

type Result<T> = std::result::Result<T, LiveError>;

fn shape(reason: impl Into<String>) -> LiveError {
    LiveError::Shape(reason.into())
}

/// What the changes since the last read touched.
#[derive(Default)]
struct Touched {
    body: bool,
    parts: bool,
    meta: bool,
    media: bool,
}

/// A paragraph's own properties, held by its mark.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Mark {
    #[serde(default, skip_serializing_if = "ParaProps::is_empty")]
    props: ParaProps,
    #[serde(default, skip_serializing_if = "CharProps::is_empty")]
    mark: CharProps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<Box<SectionProps>>,
}

impl Mark {
    fn of(paragraph: &Paragraph) -> Self {
        Mark { props: paragraph.props.clone(), mark: paragraph.mark.clone(), section: paragraph.section.clone() }
    }
}

/// A document mirrored in a Yjs document.
pub struct LiveDoc {
    ydoc: Doc,
    body: TextRef,
    parts: MapRef,
    meta: MapRef,
    media: MapRef,
    /// The document as the Yjs document holds it now.
    doc: Document,
    touched: Arc<Mutex<Touched>>,
    undo: UndoManager<()>,
    clock: Arc<AtomicU64>,
    _watch: Vec<Subscription>,
}

fn flag(touched: &Arc<Mutex<Touched>>, set: fn(&mut Touched)) -> impl Fn() + Send + Sync + 'static {
    let touched = touched.clone();
    move || {
        if let Ok(mut touched) = touched.lock() {
            set(&mut touched);
        }
    }
}

impl LiveDoc {
    /// An empty live document for the editor or server with `client_id`, which must be unique
    /// among everyone editing it (Yjs tells changes apart by it).
    fn empty(client_id: u64) -> Self {
        let ydoc = Doc::with_options(Options { client_id: ClientID::new(client_id), offset_kind: OffsetKind::Utf16, ..Options::default() });
        let body = ydoc.get_or_insert_text("body");
        let parts = ydoc.get_or_insert_map("parts");
        let meta = ydoc.get_or_insert_map("meta");
        let media = ydoc.get_or_insert_map("media");
        let touched = Arc::new(Mutex::new(Touched::default()));
        let on_body = flag(&touched, |touched| touched.body = true);
        let on_parts = flag(&touched, |touched| touched.parts = true);
        let on_meta = flag(&touched, |touched| touched.meta = true);
        let on_media = flag(&touched, |touched| touched.media = true);
        let watch = vec![
            body.observe_deep(move |_, _| on_body()),
            parts.observe_deep(move |_, _| on_parts()),
            meta.observe(move |_, _| on_meta()),
            media.observe(move |_, _| on_media()),
        ];
        let clock = Arc::new(AtomicU64::new(0));
        let now = clock.clone();
        let options = UndoOptions {
            capture_timeout_millis: UNDO_GROUP_MS,
            tracked_origins: HashSet::from([Origin::from(LOCAL)]),
            capture_transaction: None,
            timestamp: Arc::new(move || now.load(Ordering::Relaxed)),
            init_undo_stack: Vec::new(),
            init_redo_stack: Vec::new(),
        };
        let mut undo = UndoManager::with_options(&ydoc, options);
        undo.expand_scope(&body);
        undo.expand_scope(&parts);
        undo.expand_scope(&meta);
        undo.expand_scope(&media);
        let mut doc = Document::new();
        doc.body.clear();
        LiveDoc { ydoc, body, parts, meta, media, doc, touched, undo, clock, _watch: watch }
    }

    /// A live document holding `doc`: the first to open it (the server, from its saved file).
    pub fn create(doc: &Document, client_id: u64) -> Result<Self> {
        let mut live = Self::empty(client_id);
        {
            let mut txn = live.ydoc.transact_mut();
            insert_blocks(&mut txn, &live.body, 0, &doc.body)?;
            write_parts(&mut txn, &live.parts, &BTreeMap::new(), &doc.parts)?;
            write_meta(&mut txn, &live.meta, &serde_json::Map::new(), &meta_of(doc)?);
            write_media(&mut txn, &live.media, &BTreeMap::new(), &doc.media);
        }
        live.doc = doc.clone();
        live.clear_touched();
        Ok(live)
    }

    /// A live document from the state another holds ([`LiveDoc::state`]).
    pub fn join(state: &[u8], client_id: u64) -> Result<Self> {
        let mut live = Self::empty(client_id);
        live.apply(state)?;
        Ok(live)
    }

    /// The document as it is now.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Everything, as one update another can [`join`](LiveDoc::join) or apply.
    pub fn state(&self) -> Vec<u8> {
        self.ydoc.transact().encode_state_as_update_v1(&StateVector::default())
    }

    /// What this holds, for asking another for only what it lacks.
    pub fn state_vector(&self) -> Vec<u8> {
        self.ydoc.transact().state_vector().encode_v1()
    }

    /// The changes another, whose state vector is `state_vector`, hasn't seen.
    pub fn missing(&self, state_vector: &[u8]) -> Result<Vec<u8>> {
        let vector = StateVector::decode_v1(state_vector).map_err(|error| LiveError::Update(error.to_string()))?;
        Ok(self.ydoc.transact().encode_state_as_update_v1(&vector))
    }

    /// Makes this editor's change: `new` is the document after a command. Answers the update to
    /// send to the others, or `None` when nothing changed. `now_ms` groups typing for undo.
    pub fn commit(&mut self, new: &Document, now_ms: u64) -> Result<Option<Vec<u8>>> {
        self.clock.store(now_ms, Ordering::Relaxed);
        let (changed, update) = {
            let mut txn = self.ydoc.transact_mut_with(LOCAL);
            let mut changed = diff_story(&mut txn, &self.body, &self.doc.body, &new.body)?;
            changed |= write_parts(&mut txn, &self.parts, &self.doc.parts, &new.parts)?;
            if !same_meta(&self.doc, new) {
                changed |= write_meta(&mut txn, &self.meta, &meta_of(&self.doc)?, &meta_of(new)?);
            }
            changed |= write_media(&mut txn, &self.media, &self.doc.media, &new.media);
            (changed, txn.encode_update_v1())
        };
        self.clear_touched();
        self.doc = new.clone();
        Ok(changed.then_some(update))
    }

    /// Applies another's update. Answers whether the document changed; [`document`](LiveDoc::document)
    /// then holds it.
    pub fn apply(&mut self, update: &[u8]) -> Result<bool> {
        let update = Update::decode_v1(update).map_err(|error| LiveError::Update(error.to_string()))?;
        self.ydoc.transact_mut().apply_update(update).map_err(|error| LiveError::Update(error.to_string()))?;
        self.refresh()
    }

    /// Undoes this editor's last change (never another's). Answers the update to send.
    pub fn undo(&mut self, now_ms: u64) -> Result<Option<Vec<u8>>> {
        self.step(now_ms, true)
    }

    /// Redoes the change last undone. Answers the update to send.
    pub fn redo(&mut self, now_ms: u64) -> Result<Option<Vec<u8>>> {
        self.step(now_ms, false)
    }

    /// Whether there is a change of this editor's to undo.
    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    /// Whether there is an undone change to redo.
    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    fn step(&mut self, now_ms: u64, back: bool) -> Result<Option<Vec<u8>>> {
        self.clock.store(now_ms, Ordering::Relaxed);
        let before = self.ydoc.transact().state_vector();
        let done = if back { self.undo.undo_blocking() } else { self.undo.redo_blocking() };
        if !done {
            return Ok(None);
        }
        let update = self.ydoc.transact().encode_state_as_update_v1(&before);
        self.refresh()?;
        Ok(Some(update))
    }

    fn clear_touched(&self) {
        if let Ok(mut touched) = self.touched.lock() {
            *touched = Touched::default();
        }
    }

    /// Reads what the last changes touched back into the document, keeping unchanged blocks.
    fn refresh(&mut self) -> Result<bool> {
        let touched = match self.touched.lock() {
            Ok(mut touched) => std::mem::take(&mut *touched),
            Err(_) => Touched { body: true, parts: true, meta: true, media: true },
        };
        let mut doc = self.doc.clone();
        {
            let txn = self.ydoc.transact();
            if touched.body {
                doc.body = keep_shared(&self.doc.body, read_story(&txn, &self.body)?);
            }
            if touched.parts {
                doc.parts = read_parts(&txn, &self.parts, &self.doc.parts)?;
            }
            if touched.media {
                doc.media = read_media(&txn, &self.media);
            }
            if touched.meta {
                doc = with_meta(doc, read_meta(&txn, &self.meta)?)?;
            }
        }
        // Everyone deleted the whole story at once: a story keeps one empty paragraph.
        if doc.body.is_empty() {
            let block = Arc::new(Block::Para(Paragraph::new()));
            insert_blocks(&mut self.ydoc.transact_mut(), &self.body, 0, std::slice::from_ref(&block))?;
            doc.body = vec![block];
        }
        self.clear_touched();
        self.doc = doc;
        Ok(touched.body || touched.parts || touched.meta || touched.media)
    }

    /// Where `pos` is, held so it moves with others' changes: for sharing a caret.
    pub fn cursor(&self, pos: &Pos) -> Option<Vec<u8>> {
        let txn = self.ydoc.transact();
        let blocks = self.doc.story(pos.story)?;
        let (text, index) = locate(&txn, self.story_text(&txn, pos.story)?, blocks, &pos.path.0, pos.off)?;
        text.sticky_index(&txn, index, Assoc::After).map(|sticky| sticky.encode_v1())
    }

    /// The position a [`cursor`](LiveDoc::cursor) holds now, or `None` once its text is gone.
    pub fn resolve(&self, cursor: &[u8]) -> Option<Pos> {
        let sticky = StickyIndex::decode_v1(cursor).ok()?;
        let txn = self.ydoc.transact();
        let offset = sticky.get_offset(&txn)?;
        let target: &yrs::branch::Branch = &offset.branch;
        let mut stories: Vec<(StoryRef, TextRef)> = vec![(StoryRef::Body, self.body.clone())];
        for (key, value) in self.parts.iter(&txn) {
            if let (Ok(id), Out::YMap(part)) = (key.parse::<u32>(), value)
                && let Some(Out::YText(story)) = part.get(&txn, "story")
            {
                stories.push((StoryRef::Part(id), story));
            }
        }
        for (story, text) in stories {
            let blocks = self.doc.story(story)?;
            if let Some((path, off)) = find(&txn, &text, blocks, target, offset.index, &mut Vec::new()) {
                return Some(Pos::new(story, Path(path), off));
            }
        }
        None
    }

    fn story_text<T: ReadTxn>(&self, txn: &T, story: StoryRef) -> Option<TextRef> {
        match story {
            StoryRef::Body => Some(self.body.clone()),
            StoryRef::Part(id) => match self.parts.get(txn, &id.to_string()) {
                Some(Out::YMap(part)) => match part.get(txn, "story") {
                    Some(Out::YText(story)) => Some(story),
                    _ => None,
                },
                _ => None,
            },
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------------------------

fn json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| shape(error.to_string()))
}

fn from_json<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|error| shape(error.to_string()))
}

fn string_at<T: ReadTxn>(txn: &T, map: &MapRef, key: &str) -> Option<String> {
    match map.get(txn, key) {
        Some(Out::Any(Any::String(text))) => Some(text.to_string()),
        _ => None,
    }
}

/// A JSON field of a map, or its default when it has none.
fn json_at<T: ReadTxn, V: DeserializeOwned + Default>(txn: &T, map: &MapRef, key: &str) -> Result<V> {
    match string_at(txn, map, key) {
        Some(text) => from_json(&text),
        None => Ok(V::default()),
    }
}

fn set_json<V: Serialize + PartialEq>(txn: &mut TransactionMut, map: &MapRef, key: &str, old: Option<&V>, new: &V) -> Result<bool> {
    if old == Some(new) {
        return Ok(false);
    }
    map.insert(txn, key, json(new)?);
    Ok(true)
}

fn empty_map() -> MapPrelim {
    MapPrelim::from_iter(Vec::<(&str, Any)>::new())
}

fn empty_array() -> ArrayPrelim {
    ArrayPrelim::from(Vec::<Any>::new())
}

fn index(at: usize) -> Result<u32> {
    u32::try_from(at).map_err(|_| shape("too large"))
}

fn map_at<T: ReadTxn>(txn: &T, array: &ArrayRef, at: u32) -> Result<MapRef> {
    match array.get(txn, at) {
        Some(Out::YMap(map)) => Ok(map),
        _ => Err(shape("an array entry isn't a map")),
    }
}

fn array_at<T: ReadTxn>(txn: &T, map: &MapRef, key: &str) -> Result<ArrayRef> {
    match map.get(txn, key) {
        Some(Out::YArray(array)) => Ok(array),
        _ => Err(shape(format!("no {key} array"))),
    }
}

fn story_at<T: ReadTxn>(txn: &T, map: &MapRef) -> Result<TextRef> {
    match map.get(txn, "story") {
        Some(Out::YText(text)) => Ok(text),
        _ => Err(shape("no story")),
    }
}

// ---------------------------------------------------------------------------------------------
// Stories as units
// ---------------------------------------------------------------------------------------------

/// One unit of a story's text: a character or inline object with its formatting, a paragraph's
/// mark, or a table.
#[derive(Clone, Copy)]
enum Unit<'a> {
    Char(char, &'a CharProps),
    Object(&'a InlineObject, &'a CharProps),
    Mark(&'a Paragraph),
    Table(&'a Arc<Block>, &'a Table),
}

impl Unit<'_> {
    /// The same unit, formatting and all.
    fn equal(&self, other: &Self) -> bool {
        match (self, other) {
            (Unit::Char(a, x), Unit::Char(b, y)) => a == b && x == y,
            (Unit::Object(a, x), Unit::Object(b, y)) => a == b && x == y,
            (Unit::Mark(a), Unit::Mark(b)) => a.props == b.props && a.mark == b.mark && a.section == b.section,
            (Unit::Table(a, _), Unit::Table(b, _)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The same unit but perhaps differently formatted (or, for a table, changed inside).
    fn alike(&self, other: &Self) -> bool {
        match (self, other) {
            (Unit::Char(a, _), Unit::Char(b, _)) => a == b,
            (Unit::Object(a, _), Unit::Object(b, _)) => a == b,
            (Unit::Mark(_), Unit::Mark(_)) | (Unit::Table(..), Unit::Table(..)) => true,
            _ => false,
        }
    }

    fn width(&self) -> u32 {
        match self {
            Unit::Char(c, _) => c.len_utf16() as u32,
            _ => 1,
        }
    }
}

/// A paragraph's characters and objects, each with its run's formatting, then its mark.
fn paragraph_units<'a>(paragraph: &'a Paragraph, out: &mut Vec<Unit<'a>>) {
    let mut objects = paragraph.objects.iter();
    let mut runs = paragraph.runs.iter();
    let mut run_end = 0usize;
    let mut props = &paragraph.mark;
    for (at, c) in paragraph.text.char_indices() {
        while at >= run_end {
            match runs.next() {
                Some(run) => {
                    props = &run.props;
                    run_end += run.len;
                }
                None => {
                    props = &paragraph.mark;
                    run_end = usize::MAX;
                }
            }
        }
        out.push(match (c == OBJ).then(|| objects.next()).flatten() {
            Some(object) => Unit::Object(object, props),
            None => Unit::Char(c, props),
        });
    }
    out.push(Unit::Mark(paragraph));
}

fn units(blocks: &[Arc<Block>]) -> Vec<Unit<'_>> {
    let mut out = Vec::new();
    for block in blocks {
        match &**block {
            Block::Para(paragraph) => paragraph_units(paragraph, &mut out),
            Block::Table(table) => out.push(Unit::Table(block, table)),
        }
    }
    out
}

/// A block's width in its story's text.
fn width(block: &Block) -> u32 {
    match block {
        Block::Para(paragraph) => paragraph.text.chars().map(|c| c.len_utf16() as u32).sum::<u32>() + 1,
        Block::Table(_) => 1,
    }
}

fn char_attrs(props: &CharProps) -> Result<Attrs> {
    let value = if props.is_empty() { Any::Null } else { Any::from(json(props)?) };
    Ok(Attrs::from([(Arc::from(CHAR), value)]))
}

fn mark_attrs(paragraph: &Paragraph) -> Result<Attrs> {
    Ok(Attrs::from([(Arc::from(PARA), Any::from(json(&Mark::of(paragraph))?))]))
}

fn object_embed(object: &InlineObject) -> Result<Any> {
    Ok(Any::Map(Arc::new(HashMap::from([("o".to_owned(), Any::from(json(object)?))]))))
}

fn mark_embed() -> Any {
    Any::Map(Arc::new(HashMap::from([("p".to_owned(), Any::Bool(true))])))
}

/// Inserts `units` at `at`, consecutive characters of one formatting as one string.
fn insert_units(txn: &mut TransactionMut, text: &TextRef, mut at: u32, units: &[Unit<'_>]) -> Result<()> {
    let mut start = 0;
    while start < units.len() {
        match units[start] {
            Unit::Char(_, props) => {
                let mut chunk = String::new();
                while let Some(Unit::Char(c, next)) = units.get(start)
                    && *next == props
                {
                    chunk.push(*c);
                    start += 1;
                }
                text.insert_with_attributes(txn, at, &chunk, char_attrs(props)?);
                at += chunk.encode_utf16().count() as u32;
            }
            Unit::Object(object, props) => {
                text.insert_embed_with_attributes(txn, at, object_embed(object)?, char_attrs(props)?);
                at += 1;
                start += 1;
            }
            Unit::Mark(paragraph) => {
                text.insert_embed_with_attributes(txn, at, mark_embed(), mark_attrs(paragraph)?);
                at += 1;
                start += 1;
            }
            Unit::Table(_, table) => {
                let map: MapRef = text.insert_embed_with_attributes(txn, at, empty_map(), Attrs::new());
                write_table(txn, &map, table)?;
                at += 1;
                start += 1;
            }
        }
    }
    Ok(())
}

fn insert_blocks(txn: &mut TransactionMut, text: &TextRef, at: u32, blocks: &[Arc<Block>]) -> Result<()> {
    insert_units(txn, text, at, &units(blocks))
}

/// Brings a story's text (holding `old`) to `new`. The blocks the same (`Arc`) at both ends are
/// left alone; between them the units the same at both ends are kept, and what lies between is
/// reformatted (or, for a table, changed inside) when only that changed, else replaced. Answers
/// whether anything changed.
fn diff_story(txn: &mut TransactionMut, text: &TextRef, old: &[Arc<Block>], new: &[Arc<Block>]) -> Result<bool> {
    let shortest = old.len().min(new.len());
    let mut first = 0;
    while first < shortest && Arc::ptr_eq(&old[first], &new[first]) {
        first += 1;
    }
    let mut last = 0;
    while last < shortest - first && Arc::ptr_eq(&old[old.len() - 1 - last], &new[new.len() - 1 - last]) {
        last += 1;
    }
    if first == old.len() && first == new.len() {
        return Ok(false);
    }
    let base: u32 = old[..first].iter().map(|block| width(block)).sum();
    let (was, now) = (units(&old[first..old.len() - last]), units(&new[first..new.len() - last]));
    let shortest = was.len().min(now.len());
    let mut start = 0;
    while start < shortest && was[start].equal(&now[start]) {
        start += 1;
    }
    let mut end = 0;
    while end < shortest - start && was[was.len() - 1 - end].equal(&now[now.len() - 1 - end]) {
        end += 1;
    }
    let at = base + was[..start].iter().map(Unit::width).sum::<u32>();
    let (old_middle, new_middle) = (&was[start..was.len() - end], &now[start..now.len() - end]);
    if old_middle.len() == new_middle.len() && old_middle.iter().zip(new_middle).all(|(a, b)| a.alike(b)) {
        restyle(txn, text, at, old_middle, new_middle)?;
    } else {
        let width: u32 = old_middle.iter().map(Unit::width).sum();
        if width > 0 {
            text.remove_range(txn, at, width);
        }
        insert_units(txn, text, at, new_middle)?;
    }
    Ok(true)
}

/// Units alike pairwise: characters and objects get their new formatting, marks their new
/// paragraph properties, and tables are changed inside.
fn restyle(txn: &mut TransactionMut, text: &TextRef, mut at: u32, old: &[Unit<'_>], new: &[Unit<'_>]) -> Result<()> {
    let mut start = 0;
    while start < new.len() {
        match (old[start], new[start]) {
            (Unit::Char(_, _) | Unit::Object(_, _), Unit::Char(_, props) | Unit::Object(_, props)) => {
                let mut width = 0;
                while let Some(Unit::Char(_, next) | Unit::Object(_, next)) = new.get(start)
                    && *next == props
                {
                    width += new[start].width();
                    start += 1;
                }
                text.format(txn, at, width, char_attrs(props)?);
                at += width;
                continue;
            }
            (Unit::Mark(was), Unit::Mark(now)) => {
                if Mark::of(was) != Mark::of(now) {
                    text.format(txn, at, 1, mark_attrs(now)?);
                }
            }
            (Unit::Table(_, was), Unit::Table(_, now)) => {
                let map = table_at(txn, text, at)?;
                update_table(txn, &map, was, now)?;
            }
            _ => return Err(shape("units out of step")),
        }
        at += 1;
        start += 1;
    }
    Ok(())
}

/// The table embedded at `at` in a story's text.
fn table_at(txn: &TransactionMut, text: &TextRef, at: u32) -> Result<MapRef> {
    let mut seen = 0u32;
    for Diff { insert, .. } in text.diff(txn, YChange::identity) {
        let width = match &insert {
            Out::Any(Any::String(chunk)) => chunk.encode_utf16().count() as u32,
            _ => 1,
        };
        if seen == at
            && let Out::YMap(map) = insert
        {
            return Ok(map);
        }
        seen += width;
        if seen > at {
            break;
        }
    }
    Err(shape("no table where one should be"))
}

fn write_table(txn: &mut TransactionMut, map: &MapRef, table: &Table) -> Result<()> {
    set_json(txn, map, "props", None, &table.props)?;
    set_json(txn, map, "grid", None, &table.grid)?;
    set_json(txn, map, "controls", None, &table.controls)?;
    let rows: ArrayRef = map.insert(txn, "rows", empty_array());
    for (at, row) in table.rows.iter().enumerate() {
        insert_row(txn, &rows, index(at)?, row)?;
    }
    Ok(())
}

fn insert_row(txn: &mut TransactionMut, rows: &ArrayRef, at: u32, row: &Row) -> Result<()> {
    let map: MapRef = rows.insert(txn, at, empty_map());
    set_json(txn, &map, "props", None, &row.props)?;
    set_json(txn, &map, "controls", None, &row.controls)?;
    let cells: ArrayRef = map.insert(txn, "cells", empty_array());
    for (at, cell) in row.cells.iter().enumerate() {
        let cell_map: MapRef = cells.insert(txn, index(at)?, empty_map());
        set_json(txn, &cell_map, "props", None, &cell.props)?;
        set_json(txn, &cell_map, "controls", None, &cell.controls)?;
        let story: TextRef = cell_map.insert(txn, "story", TextPrelim::new(""));
        insert_blocks(txn, &story, 0, &cell.blocks)?;
    }
    Ok(())
}

/// A table changed: its own properties set, and when its rows and cells are as many as before,
/// each cell's story changed in place (so people editing different cells both keep their edits);
/// otherwise its rows are written anew.
fn update_table(txn: &mut TransactionMut, map: &MapRef, old: &Table, new: &Table) -> Result<()> {
    set_json(txn, map, "props", Some(&old.props), &new.props)?;
    set_json(txn, map, "grid", Some(&old.grid), &new.grid)?;
    set_json(txn, map, "controls", Some(&old.controls), &new.controls)?;
    let rows = array_at(txn, map, "rows")?;
    let same_shape = old.rows.len() == new.rows.len() && old.rows.iter().zip(&new.rows).all(|(was, now)| was.cells.len() == now.cells.len());
    if !same_shape {
        let length = rows.len(txn);
        rows.remove_range(txn, 0, length);
        for (at, row) in new.rows.iter().enumerate() {
            insert_row(txn, &rows, index(at)?, row)?;
        }
        return Ok(());
    }
    for (at, (was, now)) in old.rows.iter().zip(&new.rows).enumerate() {
        if was == now {
            continue;
        }
        let row = map_at(txn, &rows, index(at)?)?;
        set_json(txn, &row, "props", Some(&was.props), &now.props)?;
        set_json(txn, &row, "controls", Some(&was.controls), &now.controls)?;
        let cells = array_at(txn, &row, "cells")?;
        for (at, (was, now)) in was.cells.iter().zip(&now.cells).enumerate() {
            if was == now {
                continue;
            }
            let cell = map_at(txn, &cells, index(at)?)?;
            set_json(txn, &cell, "props", Some(&was.props), &now.props)?;
            set_json(txn, &cell, "controls", Some(&was.controls), &now.controls)?;
            diff_story(txn, &story_at(txn, &cell)?, &was.blocks, &now.blocks)?;
        }
    }
    Ok(())
}

fn push_run(paragraph: &mut Paragraph, len: usize, props: CharProps) {
    match paragraph.runs.last_mut() {
        Some(run) if run.props == props => run.len += len,
        _ => paragraph.runs.push(Run { len, props }),
    }
}

/// A story's blocks, read from its text. Text left without a mark (everyone deleted it at once)
/// still ends a paragraph.
fn read_story<T: ReadTxn>(txn: &T, text: &TextRef) -> Result<Vec<Block>> {
    let mut blocks = Vec::new();
    let mut paragraph = Paragraph::new();
    let mut open = false;
    for Diff { insert, attributes, .. } in text.diff(txn, YChange::identity) {
        let attribute = |key: &str| attributes.as_ref().and_then(|attributes| attributes.get(key)).cloned();
        let char_props = || -> Result<CharProps> {
            match attribute(CHAR) {
                Some(Any::String(json)) => from_json(&json),
                _ => Ok(CharProps::default()),
            }
        };
        match insert {
            Out::Any(Any::String(chunk)) => {
                paragraph.text.push_str(&chunk);
                push_run(&mut paragraph, chunk.len(), char_props()?);
                open = true;
            }
            Out::Any(Any::Map(embed)) if embed.contains_key("o") => {
                let Some(Any::String(json)) = embed.get("o") else { return Err(shape("an object without content")) };
                paragraph.objects.push(from_json(json)?);
                paragraph.text.push(OBJ);
                push_run(&mut paragraph, OBJ.len_utf8(), char_props()?);
                open = true;
            }
            Out::Any(Any::Map(embed)) if embed.contains_key("p") => {
                let mark: Mark = match attribute(PARA) {
                    Some(Any::String(json)) => from_json(&json)?,
                    _ => Mark::default(),
                };
                paragraph.props = mark.props;
                paragraph.mark = mark.mark;
                paragraph.section = mark.section;
                blocks.push(Block::Para(std::mem::take(&mut paragraph)));
                paragraph = Paragraph::new();
                open = false;
            }
            Out::YMap(map) => {
                if open {
                    blocks.push(Block::Para(std::mem::take(&mut paragraph)));
                    paragraph = Paragraph::new();
                    open = false;
                }
                blocks.push(Block::Table(read_table(txn, &map)?));
            }
            _ => return Err(shape("a story holds something it can't")),
        }
    }
    if open {
        blocks.push(Block::Para(paragraph));
    }
    Ok(blocks)
}

fn read_table<T: ReadTxn>(txn: &T, map: &MapRef) -> Result<Table> {
    let mut table = Table { props: json_at(txn, map, "props")?, grid: json_at(txn, map, "grid")?, rows: Vec::new(), controls: json_at(txn, map, "controls")? };
    let rows = array_at(txn, map, "rows")?;
    for at in 0..rows.len(txn) {
        let row_map = map_at(txn, &rows, at)?;
        let cells = array_at(txn, &row_map, "cells")?;
        let mut row = Row { props: json_at(txn, &row_map, "props")?, cells: Vec::new(), controls: json_at(txn, &row_map, "controls")? };
        for at in 0..cells.len(txn) {
            let cell_map = map_at(txn, &cells, at)?;
            let mut blocks: Blocks = read_story(txn, &story_at(txn, &cell_map)?)?.into_iter().map(Arc::new).collect();
            if blocks.is_empty() {
                blocks.push(Arc::new(Block::Para(Paragraph::new())));
            }
            row.cells.push(Cell { props: json_at(txn, &cell_map, "props")?, blocks, controls: json_at(txn, &cell_map, "controls")? });
        }
        table.rows.push(row);
    }
    Ok(table)
}

/// Whether two blocks hold the same, however their runs are cut.
fn same_block(a: &Block, b: &Block) -> bool {
    match (a, b) {
        (Block::Para(_), Block::Para(_)) => {
            let (mut x, mut y) = (Vec::new(), Vec::new());
            if let (Block::Para(a), Block::Para(b)) = (a, b) {
                paragraph_units(a, &mut x);
                paragraph_units(b, &mut y);
            }
            x.len() == y.len() && x.iter().zip(&y).all(|(a, b)| a.equal(b))
        }
        _ => a == b,
    }
}

/// `read` with the blocks of `old` that hold the same at both ends kept shared, so the editor's
/// caches of them hold.
fn keep_shared(old: &[Arc<Block>], read: Vec<Block>) -> Blocks {
    let shortest = old.len().min(read.len());
    let mut first = 0;
    while first < shortest && same_block(&old[first], &read[first]) {
        first += 1;
    }
    let mut last = 0;
    while last < shortest - first && same_block(&old[old.len() - 1 - last], &read[read.len() - 1 - last]) {
        last += 1;
    }
    let tail = read.len() - last;
    read.into_iter()
        .enumerate()
        .map(|(at, block)| {
            if at < first {
                old[at].clone()
            } else if at >= tail {
                old[old.len() - last + (at - tail)].clone()
            } else {
                Arc::new(block)
            }
        })
        .collect()
}

/// The story text and index of byte offset `off` in the paragraph at `path` in `blocks`.
fn locate<T: ReadTxn>(txn: &T, text: TextRef, blocks: &[Arc<Block>], path: &[u32], off: usize) -> Option<(TextRef, u32)> {
    let (first, rest) = path.split_first()?;
    let first = *first as usize;
    let before: u32 = blocks.get(..first)?.iter().map(|block| width(block)).sum();
    match (&**blocks.get(first)?, rest) {
        (Block::Para(paragraph), []) => {
            let inside: u32 = paragraph.text.char_indices().take_while(|(at, _)| *at < off).map(|(_, c)| c.len_utf16() as u32).sum();
            Some((text, before + inside))
        }
        (Block::Table(table), [row, cell, more @ ..]) => {
            let map = table_at_read(txn, &text, before)?;
            let cell_map = map_at(txn, &array_at(txn, &map_at(txn, &array_at(txn, &map, "rows").ok()?, *row).ok()?, "cells").ok()?, *cell).ok()?;
            let cell_blocks = &table.rows.get(*row as usize)?.cells.get(*cell as usize)?.blocks;
            locate(txn, story_at(txn, &cell_map).ok()?, cell_blocks, more, off)
        }
        _ => None,
    }
}

fn table_at_read<T: ReadTxn>(txn: &T, text: &TextRef, at: u32) -> Option<MapRef> {
    let mut seen = 0u32;
    for Diff { insert, .. } in text.diff(txn, YChange::identity) {
        let width = match &insert {
            Out::Any(Any::String(chunk)) => chunk.encode_utf16().count() as u32,
            _ => 1,
        };
        if seen == at
            && let Out::YMap(map) = insert
        {
            return Some(map);
        }
        seen += width;
        if seen > at {
            return None;
        }
    }
    None
}

/// The path and byte offset of index `index` of the story text `target` among `text` (whose
/// blocks are `blocks`) and the stories of its tables' cells.
fn find<T: ReadTxn>(txn: &T, text: &TextRef, blocks: &[Arc<Block>], target: &yrs::branch::Branch, index: u32, path: &mut Vec<u32>) -> Option<(Vec<u32>, usize)> {
    if std::ptr::eq(target, text.as_ref()) {
        let mut seen = 0u32;
        for (at, block) in blocks.iter().enumerate() {
            let width = width(block);
            if index < seen + width
                && let Block::Para(paragraph) = &**block
            {
                let mut inside = index - seen;
                let mut off = paragraph.text.len();
                for (byte, c) in paragraph.text.char_indices() {
                    if inside == 0 {
                        off = byte;
                        break;
                    }
                    inside = inside.saturating_sub(c.len_utf16() as u32);
                }
                let mut found = path.clone();
                found.push(at as u32);
                return Some((found, off));
            }
            seen += width;
        }
        return None;
    }
    let mut seen = 0u32;
    for (at, block) in blocks.iter().enumerate() {
        if let Block::Table(table) = &**block
            && let Some(map) = table_at_read(txn, text, seen)
            && let Ok(rows) = array_at(txn, &map, "rows")
        {
            for (r, row) in table.rows.iter().enumerate() {
                for (c, cell) in row.cells.iter().enumerate() {
                    let Ok(cell_map) = map_at(txn, &rows, r as u32).and_then(|row| array_at(txn, &row, "cells")).and_then(|cells| map_at(txn, &cells, c as u32)) else { continue };
                    let Ok(story) = story_at(txn, &cell_map) else { continue };
                    path.extend([at as u32, r as u32, c as u32]);
                    let found = find(txn, &story, &cell.blocks, target, index, path);
                    path.truncate(path.len() - 3);
                    if found.is_some() {
                        return found;
                    }
                }
            }
        }
        seen += width(block);
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Parts, meta and media
// ---------------------------------------------------------------------------------------------

/// A part without its blocks, which are its story.
fn part_shell(part: &Part) -> Part {
    Part { kind: part.kind.clone(), blocks: Vec::new(), body: part.body.clone() }
}

fn write_parts(txn: &mut TransactionMut, parts: &MapRef, old: &BTreeMap<u32, Part>, new: &BTreeMap<u32, Part>) -> Result<bool> {
    let mut changed = false;
    for (id, part) in new {
        let key = id.to_string();
        match old.get(id) {
            Some(was) if was == part => {}
            Some(was) => {
                let Some(Out::YMap(map)) = parts.get(txn, &key) else { return Err(shape("a part is missing")) };
                set_json(txn, &map, "part", Some(&part_shell(was)), &part_shell(part))?;
                diff_story(txn, &story_at(txn, &map)?, &was.blocks, &part.blocks)?;
                changed = true;
            }
            None => {
                let map: MapRef = parts.insert(txn, key.as_str(), empty_map());
                set_json(txn, &map, "part", None, &part_shell(part))?;
                let story: TextRef = map.insert(txn, "story", TextPrelim::new(""));
                insert_blocks(txn, &story, 0, &part.blocks)?;
                changed = true;
            }
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(id)) {
        parts.remove(txn, &id.to_string());
        changed = true;
    }
    Ok(changed)
}

fn read_parts<T: ReadTxn>(txn: &T, parts: &MapRef, old: &BTreeMap<u32, Part>) -> Result<BTreeMap<u32, Part>> {
    let mut out = BTreeMap::new();
    for (key, value) in parts.iter(txn) {
        let (Ok(id), Out::YMap(map)) = (key.parse::<u32>(), value) else { continue };
        let Some(shell) = string_at(txn, &map, "part") else { continue };
        let mut part: Part = from_json(&shell)?;
        let read = read_story(txn, &story_at(txn, &map)?)?;
        part.blocks = keep_shared(old.get(&id).map_or(&[][..], |was| &was.blocks), read);
        if part.blocks.is_empty() {
            part.blocks.push(Arc::new(Block::Para(Paragraph::new())));
        }
        out.insert(id, part);
    }
    Ok(out)
}

/// The document without its body, parts and media: everything kept as whole values.
fn shell(doc: &Document) -> Document {
    let mut shell = doc.clone();
    shell.body = Vec::new();
    shell.parts = BTreeMap::new();
    shell.media = BTreeMap::new();
    shell
}

fn same_meta(old: &Document, new: &Document) -> bool {
    shell(old) == shell(new)
}

/// The document's other fields as JSON by name.
fn meta_of(doc: &Document) -> Result<serde_json::Map<String, Value>> {
    match serde_json::to_value(shell(doc)).map_err(|error| shape(error.to_string()))? {
        Value::Object(mut fields) => {
            for kept_apart in ["body", "parts", "media"] {
                fields.remove(kept_apart);
            }
            Ok(fields)
        }
        _ => Err(shape("a document isn't a JSON object")),
    }
}

fn write_meta(txn: &mut TransactionMut, meta: &MapRef, old: &serde_json::Map<String, Value>, new: &serde_json::Map<String, Value>) -> bool {
    let mut changed = false;
    for (key, value) in new {
        if old.get(key) != Some(value) {
            meta.insert(txn, key.as_str(), value.to_string());
            changed = true;
        }
    }
    for key in old.keys().filter(|key| !new.contains_key(*key)) {
        meta.remove(txn, key);
        changed = true;
    }
    changed
}

fn read_meta<T: ReadTxn>(txn: &T, meta: &MapRef) -> Result<serde_json::Map<String, Value>> {
    let mut fields = serde_json::Map::new();
    for (key, value) in meta.iter(txn) {
        if let Out::Any(Any::String(json)) = value {
            fields.insert(key.to_owned(), from_json(&json)?);
        }
    }
    Ok(fields)
}

/// `doc` with its other fields from `fields`; what was never saved (kept markup) stays.
fn with_meta(doc: Document, fields: serde_json::Map<String, Value>) -> Result<Document> {
    let mut fresh: Document = serde_json::from_value(Value::Object(fields)).map_err(|error| shape(error.to_string()))?;
    fresh.body = doc.body;
    fresh.parts = doc.parts;
    fresh.media = doc.media;
    fresh.kept = doc.kept;
    fresh.missing_pictures = doc.missing_pictures;
    Ok(fresh)
}

fn write_media(txn: &mut TransactionMut, media: &MapRef, old: &BTreeMap<String, Arc<Vec<u8>>>, new: &BTreeMap<String, Arc<Vec<u8>>>) -> bool {
    let mut changed = false;
    for (key, bytes) in new {
        if old.get(key).is_some_and(|was| Arc::ptr_eq(was, bytes) || was == bytes) {
            continue;
        }
        media.insert(txn, key.as_str(), Any::Buffer(Arc::from(bytes.as_slice())));
        changed = true;
    }
    for key in old.keys().filter(|key| !new.contains_key(*key)) {
        media.remove(txn, key);
        changed = true;
    }
    changed
}

fn read_media<T: ReadTxn>(txn: &T, media: &MapRef) -> BTreeMap<String, Arc<Vec<u8>>> {
    media
        .iter(txn)
        .filter_map(|(key, value)| match value {
            Out::Any(Any::Buffer(bytes)) => Some((key.to_owned(), Arc::new(bytes.to_vec()))),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
