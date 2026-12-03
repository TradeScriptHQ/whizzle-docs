#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use wordcraft_doc::PartKind;

/// Two editors and the server's copy of one document, all from the server's state.
fn three(doc: &Document) -> (LiveDoc, LiveDoc, LiveDoc) {
    let server = LiveDoc::create(doc, 1).unwrap();
    let state = server.state();
    (server, LiveDoc::join(&state, 2).unwrap(), LiveDoc::join(&state, 3).unwrap())
}

/// An editor's change, made on a copy of its document as a command makes it.
fn edit(live: &mut LiveDoc, now: u64, change: impl FnOnce(&mut Document)) -> Vec<u8> {
    let mut doc = live.document().clone();
    change(&mut doc);
    live.commit(&doc, now).unwrap().expect("a change")
}

fn texts(doc: &Document) -> Vec<String> {
    doc.body.iter().map(|block| match &**block {
        Block::Para(paragraph) => paragraph.plain_text(),
        Block::Table(table) => table.rows.iter().flat_map(|row| row.cells.iter()).flat_map(|cell| cell.blocks.iter()).filter_map(|block| block.as_para()).map(Paragraph::plain_text).collect::<Vec<_>>().join("|"),
    }).collect()
}

/// Both editors applied each other's updates and hold the same document.
fn exchange(a: &mut LiveDoc, a_updates: &[Vec<u8>], b: &mut LiveDoc, b_updates: &[Vec<u8>]) {
    for update in b_updates {
        a.apply(update).unwrap();
    }
    for update in a_updates {
        b.apply(update).unwrap();
    }
    assert_eq!(texts(a.document()), texts(b.document()));
    assert!(a.document() == b.document(), "the two documents differ beyond their text");
}

#[test]
fn a_document_joined_from_state_is_the_same_document() {
    let mut doc = Document::from_text("First line\nSecond line");
    doc.set_custom_prop("Client", "Acme");
    doc.add_media(vec![1, 2, 3], "png");
    doc.add_part(PartKind::Header, vec![wordcraft_doc::para_block(Paragraph::with_text("Header", CharProps::default()))]);
    doc.format_range(&Pos::body(0, 0), &Pos::body(0, 5), &|props| props.bold = Some(true)).unwrap();
    let (server, a, _) = three(&doc);
    assert!(server.document() == &doc);
    assert!(a.document() == &doc, "joined:\n{:?}\noriginal:\n{:?}", a.document().body, doc.body);
}

#[test]
fn two_people_typing_in_one_paragraph_both_keep_their_words() {
    let (_, mut a, mut b) = three(&Document::from_text("hello world"));
    let from_a = edit(&mut a, 1, |doc| {
        doc.insert_text(&Pos::body(0, 0), "Ann: ", &CharProps::default()).unwrap();
    });
    let from_b = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::body(0, 11), "!", &CharProps::default()).unwrap();
    });
    exchange(&mut a, &[from_a], &mut b, &[from_b]);
    assert_eq!(texts(a.document()), ["Ann: hello world!"]);
}

#[test]
fn a_split_and_typing_in_the_same_paragraph_merge() {
    let (_, mut a, mut b) = three(&Document::from_text("one two"));
    let from_a = edit(&mut a, 1, |doc| {
        doc.split_paragraph(&Pos::body(0, 3)).unwrap();
    });
    let from_b = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::body(0, 7), " three", &CharProps::default()).unwrap();
    });
    exchange(&mut a, &[from_a], &mut b, &[from_b]);
    assert_eq!(texts(a.document()).concat().replace(' ', ""), "onetwothree");
}

#[test]
fn formatting_and_typing_elsewhere_both_stay() {
    let (_, mut a, mut b) = three(&Document::from_text("make this bold\nother"));
    let from_a = edit(&mut a, 1, |doc| {
        doc.format_range(&Pos::body(0, 10), &Pos::body(0, 14), &|props| props.bold = Some(true)).unwrap();
    });
    let from_b = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::body(1, 5), " text", &CharProps::default()).unwrap();
    });
    exchange(&mut a, &[from_a], &mut b, &[from_b]);
    let paragraph = a.document().body[0].as_para().unwrap();
    assert_eq!(paragraph.props_of_char(11).bold, Some(true));
    assert_ne!(paragraph.props_of_char(2).bold, Some(true));
    assert_eq!(texts(a.document())[1], "other text");
}

#[test]
fn undo_undoes_only_your_own_change() {
    let (_, mut a, mut b) = three(&Document::from_text("base"));
    let from_a = edit(&mut a, 1, |doc| {
        doc.insert_text(&Pos::body(0, 4), " ann", &CharProps::default()).unwrap();
    });
    let from_b = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::body(0, 0), "bob ", &CharProps::default()).unwrap();
    });
    exchange(&mut a, &[from_a], &mut b, &[from_b]);
    assert!(a.can_undo());
    let undone = a.undo(10_000).unwrap().expect("an undo");
    b.apply(&undone).unwrap();
    assert_eq!(texts(a.document()), ["bob base"]);
    assert_eq!(texts(b.document()), ["bob base"]);
    let redone = a.redo(10_001).unwrap().expect("a redo");
    b.apply(&redone).unwrap();
    assert_eq!(texts(b.document()), ["bob base ann"]);
}

#[test]
fn a_cursor_moves_with_others_typing() {
    let (_, mut a, mut b) = three(&Document::from_text("abc def"));
    let cursor = a.cursor(&Pos::body(0, 4)).unwrap();
    let from_b = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::body(0, 0), "xyz ", &CharProps::default()).unwrap();
    });
    a.apply(&from_b).unwrap();
    let moved = a.resolve(&cursor).unwrap();
    assert_eq!(moved, Pos::body(0, 8));
    assert_eq!(&a.document().body[0].as_para().unwrap().text[moved.off..], "def");
}

#[test]
fn people_editing_different_table_cells_both_keep_their_edits() {
    let mut doc = Document::from_text("before");
    let table = Table {
        rows: vec![Row { props: Default::default(), cells: vec![Cell::with_text("a1"), Cell::with_text("b1")], controls: Default::default() }],
        grid: vec![100.0, 100.0],
        ..Table::default()
    };
    doc.body.push(Arc::new(Block::Table(table)));
    doc.body.push(wordcraft_doc::para_block(Paragraph::new()));
    let (_, mut a, mut b) = three(&doc);
    let from_a = edit(&mut a, 1, |doc| {
        doc.insert_text(&Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), 2), "-ann", &CharProps::default()).unwrap();
    });
    let from_b = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::new(StoryRef::Body, Path(vec![1, 0, 1, 0]), 2), "-bob", &CharProps::default()).unwrap();
    });
    exchange(&mut a, &[from_a], &mut b, &[from_b]);
    assert_eq!(texts(a.document())[1], "a1-ann|b1-bob");
}

#[test]
fn styles_parts_and_media_reach_the_others() {
    let (_, mut a, mut b) = three(&Document::from_text("text"));
    let from_a = edit(&mut a, 1, |doc| {
        doc.set_custom_prop("Status", "Draft");
        doc.add_media(vec![9, 9, 9], "png");
        doc.add_part(PartKind::Footer, vec![wordcraft_doc::para_block(Paragraph::with_text("Page", CharProps::default()))]);
    });
    b.apply(&from_a).unwrap();
    assert!(a.document() == b.document());
    assert_eq!(b.document().custom_prop("Status"), Some("Draft"));
    assert_eq!(b.document().media.len(), 1);
    assert_eq!(b.document().parts.len(), 1);
}

#[test]
fn another_change_keeps_untouched_blocks_shared() {
    let (_, mut a, mut b) = three(&Document::from_text("one\ntwo\nthree"));
    let before = b.document().body.clone();
    let from_a = edit(&mut a, 1, |doc| {
        doc.insert_text(&Pos::body(1, 3), "!", &CharProps::default()).unwrap();
    });
    assert!(b.apply(&from_a).unwrap());
    let after = &b.document().body;
    assert!(Arc::ptr_eq(&before[0], &after[0]) && Arc::ptr_eq(&before[2], &after[2]));
    assert!(!Arc::ptr_eq(&before[1], &after[1]));
}

#[test]
fn an_editor_offline_merges_when_it_comes_back() {
    let (mut server, mut a, mut b) = three(&Document::from_text("shared"));
    // a is offline: its changes queue; b's reach the server.
    let a1 = edit(&mut a, 1, |doc| {
        doc.insert_text(&Pos::body(0, 6), " a", &CharProps::default()).unwrap();
    });
    let a2 = edit(&mut a, 2000, |doc| {
        doc.split_paragraph(&Pos::body(0, 0)).unwrap();
    });
    let b1 = edit(&mut b, 1, |doc| {
        doc.insert_text(&Pos::body(0, 0), "b ", &CharProps::default()).unwrap();
    });
    server.apply(&b1).unwrap();
    // Back online: a sends what the server lacks and gets what it lacks.
    let to_server = a.missing(&server.state_vector()).unwrap();
    let to_a = server.missing(&a.state_vector()).unwrap();
    server.apply(&to_server).unwrap();
    a.apply(&to_a).unwrap();
    b.apply(&a1).unwrap();
    b.apply(&a2).unwrap();
    assert!(server.document() == a.document() && a.document() == b.document());
    assert!(texts(a.document()).concat().contains("b shared a"));
}

#[test]
fn nothing_changed_sends_nothing() {
    let (_, mut a, _) = three(&Document::from_text("same"));
    let doc = a.document().clone();
    assert_eq!(a.commit(&doc, 1).unwrap(), None);
}

/// A small deterministic random source (no dependency).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % below.max(1)
    }
}

/// A random edit of the kinds typing makes: insert, delete (across paragraphs too), Enter, bold.
fn random_edit(doc: &mut Document, rng: &mut Lcg) {
    let block = rng.next(doc.body.len());
    let Some(paragraph) = doc.body[block].as_para() else { return };
    let len = paragraph.text.len();
    let at = paragraph.text.char_indices().map(|(at, _)| at).chain([len]).nth(rng.next(paragraph.text.chars().count() + 1)).unwrap_or(0);
    match rng.next(5) {
        0 | 1 => {
            let words = ["a", "bc", "déf", " ", "日本", "xyz "];
            doc.insert_text(&Pos::body(block, at), words[rng.next(words.len())], &CharProps::default()).unwrap();
        }
        2 => {
            doc.split_paragraph(&Pos::body(block, at)).unwrap();
        }
        3 => {
            // From here to somewhere in this or the next paragraph.
            let next = (block + rng.next(2)).min(doc.body.len() - 1);
            let Some(other) = doc.body[next].as_para() else { return };
            let end = if next == block { (at + 1).min(len) } else { other.text.char_indices().map(|(at, _)| at).next().unwrap_or(0) };
            let end = if next == block { paragraph.text.char_indices().map(|(at, _)| at).chain([len]).find(|offset| *offset >= end).unwrap_or(len) } else { end };
            let _ = doc.delete_range(&Pos::body(block, at), &Pos::body(next, end));
        }
        _ => {
            let end = paragraph.text.char_indices().map(|(at, _)| at).chain([len]).find(|offset| *offset > at).unwrap_or(len);
            doc.format_range(&Pos::body(block, at), &Pos::body(block, end), &|props| props.bold = Some(true)).unwrap();
        }
    }
}

#[test]
fn random_concurrent_editing_converges_and_reads_back_exactly() {
    for seed in 1..40u64 {
        let mut rng = Lcg(seed);
        let (mut server, a, b) = three(&Document::from_text("The quick brown fox\njumps over\nthe lazy dog"));
        let mut editors = [a, b];
        let mut sent: Vec<Vec<Vec<u8>>> = vec![Vec::new(), Vec::new()];
        for round in 0..30u64 {
            let who = rng.next(2);
            let editor = &mut editors[who];
            let mut doc = editor.document().clone();
            random_edit(&mut doc, &mut rng);
            if let Some(update) = editor.commit(&doc, round * 1000).unwrap() {
                // What the shared state holds reads back as the editor's document.
                let reread = LiveDoc::join(&editor.state(), 99).unwrap();
                assert_eq!(texts(reread.document()), texts(editor.document()), "seed {seed} round {round}");
                sent[who].push(update);
            }
            // Now and then the other side catches up.
            if rng.next(3) == 0 {
                let other = 1 - who;
                for update in std::mem::take(&mut sent[who]) {
                    server.apply(&update).unwrap();
                    editors[other].apply(&update).unwrap();
                }
            }
        }
        for who in 0..2 {
            for update in std::mem::take(&mut sent[who]) {
                server.apply(&update).unwrap();
                editors[1 - who].apply(&update).unwrap();
            }
        }
        assert_eq!(texts(editors[0].document()), texts(editors[1].document()), "seed {seed}");
        assert_eq!(texts(server.document()), texts(editors[0].document()), "seed {seed}");
        assert!(editors[0].document() == editors[1].document(), "seed {seed}: equal text, different documents");
    }
}
