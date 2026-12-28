//! Which processed records C7 `search` still answers as passages: those of curated documents, until
//! every fact taken from them is refuted. All people, places and texts are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use paseka_garden::api::Garden;
use paseka_garden::store::Store;
use paseka_garden::wire::c7;
use support::{
    Scratch, accept, ask_forget, before_the_journal, cand_from, clear_forgotten, corrected,
    fact_saying, hits, is_passage, judged, lexical, lexical_garden, lifted, merge, owner_garden,
    process_into, searched, settle,
};

/// Refs in free text about a message or a conversation, one per line, in English and Russian.
const MESSAGE_REFS: &str = include_str!("fixtures/message-refs.txt");

const LIKES: &str = "The owner likes green tea.";
const DISLIKES: &str = "The owner does not drink green tea.";

const DOC: &str = "notes/clinic.md";
/// The text of the record from [`DOC`], found by [`CODE`], which no fact holds.
const SECTION: &str = "The clinic is at 5 Elm Street, its door code is 4417.";
const CODE: &str = "4417";
const STREET: &str = "The clinic is on Elm Street.";
const HOURS: &str = "The clinic opens at nine.";

/// The texts C7 `search` finds for `q` at `now`.
fn texts(g: &mut Garden, q: &str, now: i64) -> Vec<String> {
    hits(g, q, now).into_iter().map(|(_, _, t)| t).collect()
}

#[test]
fn a_corrected_text_leaves_search_and_stays_found_as_of_before_the_correction() {
    for source in MESSAGE_REFS.lines().chain(["msg:10", DOC]) {
        let mut g = owner_garden();
        let old = accept(&mut g, &cand_from(source, LIKES), 100);
        settle(&mut g.store_mut(), 100);
        corrected(&mut g, &old, DISLIKES, 300);

        assert_eq!(texts(&mut g, "green tea", 400), [DISLIKES], "{source}");
        let then = searched(&mut g, None, "green tea", Some(200), None, None, 400);
        assert!(
            then.iter()
                .any(|f| f.fact_id.as_ref() == Some(&old) && f.fact == LIKES),
            "{source}: {then:?}"
        );
    }
}

#[test]
fn a_record_in_force_is_a_passage_only_when_its_source_ref_is_the_path_of_a_file() {
    let documents = [
        DOC,
        "notes/servers.md#Admin",
        "README.md",
        "notes/my clinic.md",
        "/srv/notes.d/clinic.txt",
        "journal/queue.md#2026-10-19 11:00 \"scouting\"",
    ];
    let others = [
        "msg:10",
        "archive:notes.md",
        "import:notes/places.md",
        "https://example.org/clinic.html",
        "owner",
        "notes/clinic",
        "notes/.md",
        "notes.d/clinic",
    ];
    let refs = documents
        .iter()
        .map(|r| (*r, true))
        .chain(others.iter().map(|r| (*r, false)))
        .chain(MESSAGE_REFS.lines().map(|r| (r, false)));
    for (source, passage) in refs {
        let mut g = owner_garden();
        let fact = cand_from(source, STREET);
        let (record, _) = lifted(&mut g, &cand_from(source, SECTION), vec![fact], 100);
        assert_eq!(
            is_passage(&mut g, &record, CODE, None, 200),
            passage,
            "{source}"
        );
    }
}

#[test]
fn a_document_is_a_passage_until_its_last_fact_is_refuted_or_when_it_gave_none() {
    let mut g = owner_garden();
    let facts = vec![cand_from(DOC, STREET), cand_from(DOC, HOURS)];
    let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), facts, 100);
    corrected(&mut g, &ids[0], "The clinic is on Oak Street.", 200);
    assert!(is_passage(&mut g, &record, CODE, None, 250));
    corrected(&mut g, &ids[1], "The clinic opens at ten.", 300);
    assert!(!is_passage(&mut g, &record, CODE, None, 400));
    assert!(is_passage(&mut g, &record, CODE, Some(250), 400));

    let mut g = owner_garden();
    let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), Vec::new(), 100);
    assert_eq!(ids, [""; 0]);
    assert!(is_passage(&mut g, &record, CODE, None, 200));
}

#[test]
fn a_fact_an_entity_merge_or_its_undo_moved_counts_through_its_copy() {
    for undone in [false, true] {
        let mut g = lexical_garden(&[("p-ada", "Ada Example"), ("p-bob", "Bob Sample")], &[]);
        let fact = vec![cand_from(DOC, STREET)];
        let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 100);
        let id = merge(&mut g, "p-ada", "p-bob", 200);
        assert!(is_passage(&mut g, &record, CODE, None, 210));
        if undone {
            g.store_mut().unmerge(id, "owner", 300).unwrap();
            assert!(is_passage(&mut g, &record, CODE, None, 310));
        }
        let moved = fact_saying(&g, STREET);
        corrected(&mut g, &moved, "The clinic is on Oak Street.", 400);
        assert!(
            !is_passage(&mut g, &record, CODE, None, 500),
            "merge undone: {undone}"
        );
    }
}

#[test]
fn an_undone_correction_brings_the_passage_back() {
    let mut g = owner_garden();
    let fact = vec![cand_from(DOC, STREET)];
    let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 100);
    let change_id = corrected(&mut g, &ids[0], "The clinic is on Oak Street.", 200);
    assert!(!is_passage(&mut g, &record, CODE, None, 300));
    g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, 400)
        .unwrap();
    assert!(is_passage(&mut g, &record, CODE, None, 500));
}

#[test]
fn a_fact_merged_as_a_duplicate_stands_as_long_as_the_fact_it_repeats() {
    let mut g = owner_garden();
    let earlier = accept(
        &mut g,
        &cand_from("msg:1", "The clinic stands on Elm Street."),
        100,
    );
    settle(&mut g.store_mut(), 100);
    let record = g
        .garden_propose(&cand_from(DOC, SECTION), 200)
        .unwrap()
        .proposal_id;
    let given = process_into(&mut g, &record, vec![cand_from(DOC, STREET)], 200);
    judged(
        &mut g,
        given[0].fact_id.as_deref().unwrap(),
        &earlier,
        c7::ReconcileRelation::Duplicate,
        c7::ReconcileApplied::Merged,
        250,
    );
    assert!(is_passage(&mut g, &record, CODE, None, 300));
    corrected(&mut g, &earlier, "The clinic is on Oak Street.", 400);
    assert!(!is_passage(&mut g, &record, CODE, None, 500));
}

#[test]
fn a_fact_said_again_with_an_end_is_not_refuted() {
    let mut g = owner_garden();
    let fact = vec![cand_from(DOC, STREET)];
    let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 100);
    let ended = c7::ProposeRequest {
        valid_to: Some(1_000.0),
        ..cand_from("msg:2", STREET.trim_end_matches('.'))
    };
    accept(&mut g, &ended, 200);
    settle(&mut g.store_mut(), 200);
    assert!(is_passage(&mut g, &record, CODE, None, 300));
    assert!(is_passage(&mut g, &record, CODE, None, 2_000));
}

#[test]
fn a_document_goes_when_the_fact_it_repeated_is_forgotten() {
    let mut g = owner_garden();
    accept(&mut g, &cand_from("c8:41", STREET), 100);
    settle(&mut g.store_mut(), 100);
    let fact = vec![cand_from(DOC, STREET)];
    let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 200);
    assert!(is_passage(&mut g, &record, CODE, None, 250));
    ask_forget(&mut g, "c8:41", false, 300);
    clear_forgotten(&mut g, 310);
    assert!(!is_passage(&mut g, &record, CODE, None, 400));
}

#[test]
fn a_fact_that_ended_when_it_was_recorded_to_or_expired_is_not_refuted() {
    let ended = c7::ProposeRequest {
        valid_to: Some(500.0),
        ..cand_from(DOC, STREET)
    };
    let expired = c7::ProposeRequest {
        ttl_kind: Some(c7::TtlKind::Weather),
        ..cand_from(DOC, STREET)
    };
    let expired_before_its_start = c7::ProposeRequest {
        valid_from: Some(50_000.0),
        ..expired.clone()
    };
    for (fact, closed) in [(ended, 0), (expired, 1), (expired_before_its_start, 1)] {
        let mut g = owner_garden();
        let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), vec![fact.clone()], 100);
        assert_eq!(g.store_mut().mark_expired(20_000).unwrap().len(), closed);
        assert!(is_passage(&mut g, &record, CODE, None, 20_100), "{fact:?}");
    }
}

#[test]
fn a_store_of_an_earlier_schema_answers_no_refuted_record_it_already_holds() {
    let scratch = Scratch::new();
    let path = scratch.store();
    let mut g = lexical(Store::open(&path).unwrap());
    let free_ref = MESSAGE_REFS.lines().next().unwrap();
    let likes = accept(&mut g, &cand_from(free_ref, LIKES), 100);
    settle(&mut g.store_mut(), 100);
    corrected(&mut g, &likes, DISLIKES, 200);
    let fact = vec![cand_from(DOC, STREET)];
    let (refuted, ids) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 300);
    corrected(&mut g, &ids[0], "The clinic is on Oak Street.", 400);
    let section = cand_from("notes/pool.md", "The pool locker is 4417.");
    let fact = vec![cand_from("notes/pool.md", "Ada swims on Fridays.")];
    let (standing, _) = lifted(&mut g, &section, fact, 500);
    drop(g);
    before_the_journal(&path, "");

    let mut g = lexical(Store::open(&path).unwrap());
    assert_eq!(texts(&mut g, "green tea", 600), [DISLIKES]);
    assert!(!is_passage(&mut g, &refuted, CODE, None, 600));
    assert!(is_passage(&mut g, &standing, CODE, None, 600));
}
