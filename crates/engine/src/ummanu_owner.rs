//! The questions of ummanu's board that wait for the owner (ADR-0204 sections 2 and 6), an
//! owner-designed addition, not a port: a run gives each handover of a card once to the owner inbox
//! as the event `sprint_question`, through `paseka-inbox sprint-event` beside its own binary.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c1::Kind;
use serde_json::{Value, json};

use crate::child;
use crate::ummanu_run::{Board, Part, Question, Settings, Stop, load, store, string_or_null, text};

/// The state file in the directory of `engine.journal`: the handovers the inbox took of the
/// questions that still wait for the owner.
pub const FILE: &str = "ummanu_owner.json";
/// The program that publishes the event.
const INBOX: &str = "paseka-inbox";
/// Longest one run of [`INBOX`] takes before it is killed.
const INBOX_DEADLINE: Duration = Duration::from_secs(10);

/// What the part of the owner did.
#[derive(Default)]
struct Handed {
    /// Events the inbox took.
    events: usize,
    /// The cards whose handover has no id the owner's answer could name.
    unnamed: Vec<String>,
}

/// Gives the inbox an event for each of `questions` whose handover it has not taken yet, until
/// `end`; `config` is the config file of [`INBOX`].
pub(crate) fn hand_over(
    settings: &Settings,
    config: Option<&Path>,
    questions: &[Question],
    end: Instant,
) -> Part {
    let mut part = Part::default();
    let mut handed = Handed::default();
    if let Err(stop) = hand_new(settings, config, questions, end, (&mut handed, &mut part)) {
        part.note(stop);
    }
    let waiting = questions.iter().filter(|q| !q.for_client).count();
    part.line = format!(
        "questions for the owner {waiting}, handed over {}",
        handed.events
    );
    if !handed.unnamed.is_empty() {
        let cards = handed.unnamed.join(", ");
        let _ = write!(
            part.line,
            ", not handed over for want of an event id {cards}"
        );
    }
    part
}

/// [`hand_over`] up to a [`Stop`] that holds for every question, with what it did in `handed`;
/// one that holds for a single question is noted in `part`.
fn hand_new(
    settings: &Settings,
    config: Option<&Path>,
    questions: &[Question],
    end: Instant,
    (handed, part): (&mut Handed, &mut Part),
) -> Result<(), Stop> {
    let store = |taken: &[Taken]| {
        let entries = taken.iter().map(Taken::value).collect();
        store(&settings.journal, FILE, entries)
    };
    let mut taken = load(&settings.journal, FILE, Taken::read)?;
    let kept = taken.len();
    taken.retain(|taken| questions.iter().any(|q| taken.is_of(q)));
    if taken.len() != kept {
        store(&taken)?;
    }
    let new: Vec<&Question> = questions
        .iter()
        .filter(|q| !q.for_client && !taken.iter().any(|taken| taken.is_of(q)))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    let this = std::env::current_exe().map_err(|e| Stop::Failed(format!("this binary: {e}")))?;
    let inbox = Inbox {
        program: this.with_file_name(INBOX),
        config,
        end,
        board: Board::open(
            &settings.ummanu,
            end.saturating_duration_since(Instant::now()),
        )?,
    };
    for question in new {
        if Instant::now() >= end {
            let reason = "no time was left for every question for the owner";
            return Err(Stop::Away(reason.to_owned()));
        }
        match inbox.hand(question) {
            Ok(Outcome::Taken) => {
                handed.events += 1;
                taken.push(Taken::of(question));
                store(&taken)?;
            }
            Ok(Outcome::Unnamed) => handed.unnamed.push(question.reference.clone()),
            Ok(Outcome::Over) => {}
            Err(stop) => part.note(stop),
        }
    }
    Ok(())
}

/// What became of a question for the owner.
enum Outcome {
    /// The inbox took its event.
    Taken,
    /// Its handover has no event id.
    Unnamed,
    /// Its card no longer waits for the owner.
    Over,
}

/// The way of a question from the board to the owner inbox.
struct Inbox<'a> {
    /// [`INBOX`] beside this binary, never one of `PATH`.
    program: PathBuf,
    config: Option<&'a Path>,
    /// When the last run of `program` ends.
    end: Instant,
    board: Board<'a>,
}

impl Inbox<'_> {
    /// Reads the card of `question` and gives the inbox the event of its handover.
    fn hand(&self, question: &Question) -> Result<Outcome, Stop> {
        let arguments = json!({"ref": question.reference});
        let handover = self.board.call("read_card", &arguments, |card| {
            Handover::read(question, card)
        })?;
        match handover {
            Handover::Event(event) => self.publish(question, &event).map(|()| Outcome::Taken),
            Handover::Unnamed => Ok(Outcome::Unnamed),
            Handover::Over => Ok(Outcome::Over),
        }
    }

    /// Runs the program with the `event` of `question` on its stdin.
    fn publish(&self, question: &Question, event: &Value) -> Result<(), Stop> {
        let mut command = Command::new(&self.program);
        command.arg("sprint-event");
        if let Some(config) = self.config {
            command.arg("--config").arg(config);
        }
        let named = format!("{INBOX} sprint-event for {}", question.reference);
        let deadline = self.end.min(Instant::now() + INBOX_DEADLINE);
        let ended = child::run(&mut command, event.to_string().into_bytes(), deadline)
            .map_err(|e| Stop::Failed(format!("cannot run {}: {e}", self.program.display())))?
            .ok_or_else(|| Stop::Away(format!("{named} did not end in time and was killed")))?;
        if ended.status.success() {
            return Ok(());
        }
        let reason = format!("{named} {}", self.board.shown(&ended.failure()));
        Err(Stop::new(ended.status.code() == Some(1), reason))
    }
}

/// The handover of a card as the board shows it.
enum Handover {
    /// The event of it.
    Event(Value),
    /// It has no event id.
    Unnamed,
    /// The card no longer waits for the owner.
    Over,
}

impl Handover {
    /// The handover in the `card` of `question`; none when it is not of the contract's form.
    fn read(question: &Question, card: &Value) -> Option<Self> {
        let handover = &card["handover"];
        if handover.is_null() {
            return Some(Self::Over);
        }
        let event = string_or_null(handover, "event_id")?;
        if event.is_null() {
            return Some(Self::Unnamed);
        }
        let mut payload = json!({
            "source": "ummanu",
            "card": question.reference,
            "card_kind": question.kind,
            "title": text(card, "title")?,
            "handover_event": event,
            "reason": text(handover, "reason")?,
        });
        if question.sprint.is_string() {
            payload["sprint"] = question.sprint.clone();
        }
        let kind = Kind::SprintQuestion.as_str();
        Some(Self::Event(json!({"kind": kind, "payload": payload})))
    }
}

/// A handover the inbox took, by the wait of its question.
struct Taken {
    reference: String,
    /// A time or null.
    waiting_since: Value,
}

impl Taken {
    fn of(question: &Question) -> Self {
        Self {
            reference: question.reference.clone(),
            waiting_since: question.waiting_since.clone(),
        }
    }

    /// Whether `question` still waits for the owner by this handover.
    fn is_of(&self, question: &Question) -> bool {
        !question.for_client
            && self.reference == question.reference
            && self.waiting_since == question.waiting_since
    }

    /// The entry `value` of [`FILE`]; none when it is malformed.
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            reference: text(value, "ref")?,
            waiting_since: string_or_null(value, "waiting_since")?,
        })
    }

    /// The entry of [`FILE`].
    fn value(&self) -> Value {
        json!({"ref": self.reference, "waiting_since": self.waiting_since})
    }
}
