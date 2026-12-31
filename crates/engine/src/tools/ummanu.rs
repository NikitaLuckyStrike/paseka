//! The assistant's tool over ummanu, the pipeline whose product owner it can be (ADR-0204): one
//! call is one action on a session of its own with ummanu's MCP server, opened only then. The
//! engine decides which turn may use which action and makes the `request_id` of every write. An
//! owner-designed addition, not a port.

use std::fmt::Write as _;
use std::time::Duration;

use paseka_contracts::generated::c4g;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::redact::mask_values;
use super::{
    Context, Interrupt, Output, Tool, UMMANU, choice_arg, hex, object_schema, typed_arg, untrusted,
};
use crate::journal::Turn;
use crate::mcp::{Connection, Refusal};
use crate::policy::{Origin, canonical};
use crate::ummanu::{Settings, is_sprint_session, tool_error};

/// Longest one call takes, the closing of its session included.
const DEADLINE: Duration = Duration::from_secs(15);
/// The argument of a write that only the engine sets.
const REQUEST_ID: &str = "request_id";
/// What the model may do after a write whose answer is no proof that it failed.
const REPEAT: &str = "Repeat the same call in this turn: ummanu carries it out only once.";

/// The description before the actions.
const INTRO: &str = "Read the board of ummanu, the owner's pipeline of coding agents, and act as \
    its product owner. A call is one action with its arguments, all required but those marked \
    with `?`. An action may be used only in the turns named above it. The owner's answer to a \
    question cannot be passed on through this tool yet: ask the owner to answer on the card's \
    page in ummanu's dashboard.";

/// The turns that may use an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turns {
    Every,
    OwnerOrSprint,
    Owner,
}

impl Turns {
    /// The turns in words.
    fn named(self) -> &'static str {
        match self {
            Self::Every => "every turn",
            Self::OwnerOrSprint => {
                "a turn on the owner's own message on the main channel or a turn of a sprint's \
                 session"
            }
            Self::Owner => "a turn on the owner's own message on the main channel",
        }
    }
}

/// One tool of ummanu's server as an action.
#[derive(Debug, Clone, Copy)]
struct Action {
    name: &'static str,
    /// Its arguments in parentheses and what it does.
    usage: &'static str,
    turns: Turns,
    /// For a write, the action that shows whether it was carried out.
    check: Option<&'static str>,
}

/// An action that changes nothing.
const fn read(name: &'static str, usage: &'static str) -> Action {
    Action {
        name,
        usage,
        turns: Turns::Every,
        check: None,
    }
}

/// An action that changes the board, which `check` then shows.
const fn write(
    name: &'static str,
    usage: &'static str,
    turns: Turns,
    check: &'static str,
) -> Action {
    Action {
        name,
        usage,
        turns,
        check: Some(check),
    }
}

/// Every action, those of the same turns together.
const ACTIONS: [Action; 11] = [
    read(
        "open_questions",
        "(): the questions that wait, the longest wait first",
    ),
    read("read_card", "(ref): a card with its comments"),
    read(
        "read_sprint",
        "(ref): a sprint with its goal, Definition of Done, cards and comments",
    ),
    read(
        "list_sprints",
        "(status?: open|closed|stopped|all, limit?): the sprints, open ones by default",
    ),
    read(
        "list_products",
        "(limit?): the products with their projects and open issues",
    ),
    write(
        "answer_decision",
        "(ref, decision, how_to_verify): settles a decision card",
        Turns::OwnerOrSprint,
        "read_card",
    ),
    write(
        "complete_operation",
        "(ref, what_was_done, how_to_verify): records an operation that is already done",
        Turns::OwnerOrSprint,
        "read_card",
    ),
    write(
        "hand_to_owner",
        "(ref, reason): the card waits for the owner",
        Turns::OwnerOrSprint,
        "read_card",
    ),
    write(
        "comment",
        "(ref, text): a comment on a card or a sprint",
        Turns::OwnerOrSprint,
        "read_card or read_sprint",
    ),
    write(
        "file_issue",
        "(product, kind: bug|feature|question|improvement, priority: P0|P1|P2|P3, title, \
         description): a new issue",
        Turns::OwnerOrSprint,
        "list_products",
    ),
    write(
        "open_sprint",
        "(goal, definition_of_done: [text], product, issues: [ref], projects: [name]): a new \
         sprint",
        Turns::Owner,
        "list_sprints",
    ),
];

/// The tool `ummanu` of one turn.
pub struct Ummanu {
    settings: Settings,
    turn: Turn,
    origin: Origin,
    sprint_session: bool,
}

impl Ummanu {
    /// The tool over the installation of `settings` for `turn` of `origin` in the session `key`.
    pub fn new(settings: Settings, turn: Turn, key: &str, origin: Origin) -> Self {
        Self {
            settings,
            turn,
            origin,
            sprint_session: is_sprint_session(key),
        }
    }

    /// Refuses `action` unless this turn may use it.
    fn admit(&self, action: Action) -> Result<(), String> {
        let owner = self.origin == Origin::TopLevelOwner;
        let admitted = match action.turns {
            Turns::Every => true,
            Turns::OwnerOrSprint => owner || self.sprint_session,
            Turns::Owner => owner,
        };
        if admitted {
            return Ok(());
        }
        Err(format!(
            "{} is refused in this turn, nothing was sent: only {} may use it",
            action.name,
            action.turns.named()
        ))
    }

    /// The arguments of `action` in `input`, with the `request_id` of a write: the same for the
    /// same call of the same turn in any order of its keys, another for any other call.
    fn arguments(&self, action: Action, input: &Map<String, Value>) -> Result<Value, String> {
        let mut arguments = match input.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return Err("arguments must be an object".to_owned()),
        };
        if arguments.contains_key(REQUEST_ID) {
            return Err(format!("the engine sets {REQUEST_ID}: leave it out"));
        }
        if action.check.is_some() {
            let Turn { session, number } = self.turn;
            let mut call = String::new();
            canonical(&json!([session, number, action.name, arguments]), &mut call);
            let id = hex(&Sha256::digest(call.as_bytes()));
            arguments.insert(REQUEST_ID.to_owned(), id.into());
        }
        Ok(Value::Object(arguments))
    }

    #[cold]
    fn call(&self, input: &Map<String, Value>, interrupt: &Interrupt) -> Result<Output, String> {
        let action = action_of(input).ok_or_else(|| {
            format!(
                "action must be one of {}",
                ACTIONS.map(|a| a.name).join(", ")
            )
        })?;
        self.admit(action)?;
        let arguments = self.arguments(action, input)?;
        let settings = &self.settings;
        let token = settings.token()?;
        let explain = |refusal: &Refusal| settings.explain(refusal, &token, DEADLINE);
        let ummanu = Connection::open(UMMANU, &settings.endpoint, &token, DEADLINE, interrupt)
            .map_err(|refusal| match action.check {
                Some(_) => format!("{}. Nothing was changed", explain(&refusal)),
                None => explain(&refusal),
            })?;
        let refusal = match ummanu.call(action.name, &arguments) {
            Ok(answer) => {
                let answer = answer.to_string();
                let shown = mask_values(&answer, std::slice::from_ref(&token));
                return Ok(untrusted(UMMANU, Output::ok(shown)));
            }
            Err(refusal) => refusal,
        };
        if let Refusal::Tool(error) = &refusal
            && let Some((code, message)) = tool_error(error, &token)
        {
            let mut output = untrusted(UMMANU, Output::error(format!("{code}: {message}")));
            let repeatable = matches!(code.as_str(), "backend_unavailable" | "internal_error");
            if repeatable && action.check.is_some() {
                let _ = write!(output.content, "\n{REPEAT}");
            }
            return Ok(output);
        }
        let why = explain(&refusal);
        Err(match self.outcome_unknown(input) {
            // A refused token is refused before any tool runs.
            Some(_) if refusal == Refusal::Unauthorized => format!("{why}. Nothing was changed"),
            Some(unknown) => format!("{why}. {unknown}"),
            None => why,
        })
    }
}

/// The action `input` names.
fn action_of(input: &Map<String, Value>) -> Option<Action> {
    let name = input.get("action")?.as_str()?;
    ACTIONS.into_iter().find(|action| action.name == name)
}

impl Tool for Ummanu {
    fn definition(&self) -> c4g::Tool {
        let mut description = INTRO.to_owned();
        let mut turns = None;
        for action in ACTIONS {
            if turns != Some(action.turns) {
                turns = Some(action.turns);
                let _ = write!(description, "\nIn {}:", action.turns.named());
            }
            let _ = write!(description, "\n- {}{}", action.name, action.usage);
        }
        let properties = json!({
            "action": choice_arg(&ACTIONS.map(|a| a.name), "What to do."),
            "arguments": typed_arg("object", "The arguments of the action by name."),
        });
        c4g::Tool {
            name: UMMANU.into(),
            description,
            input_schema: object_schema(properties, &["action"]),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, ctx: Context<'_>) -> Output {
        self.call(input, ctx.interrupt)
            .unwrap_or_else(Output::error)
    }

    fn outcome_unknown(&self, input: &Map<String, Value>) -> Option<String> {
        let check = action_of(input)?.check?;
        Some(format!(
            "The outcome is unknown: ummanu may have carried the call out. {REPEAT} In a later \
             turn look with {check} before you call again."
        ))
    }
}
