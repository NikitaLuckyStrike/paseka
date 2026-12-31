//! A synthetic ummanu server for product owners on `tests/fake_mcp/`: it takes one bearer token,
//! keeps no session and answers its reading tools as event streams, with the shapes of ummanu's
//! `docs/operations/external-po.md`, from the [`Board`] a test sets. A test crate uses it with
//! `mod fake_gateway; mod fake_mcp; mod fake_ummanu;`.

#![allow(dead_code, reason = "each test crate uses its own part of the fake")]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use paseka_stash::{Secret, Store};
use serde_json::{Value, json};

use crate::fake_gateway::Scratch;
use crate::fake_mcp::{FakeMcp, Reply, Spec};

/// The token the fake takes.
pub(crate) const TOKEN: &str = "synthetic-po-token-5f1c9e";
/// The items a listing holds when the call names no `limit`.
const DEFAULT_LIMIT: usize = 50;

/// Makes a tool's document from the board and the call's arguments.
type Tool = fn(&Board, &Value) -> Value;

/// What the fake's tools answer from.
#[derive(Debug, Default)]
pub(crate) struct Board {
    /// The active products, each with all its open `issues`; [`product`] makes one.
    pub(crate) products: Vec<Value>,
    /// Every sprint, newest first; [`sprint`] makes one.
    pub(crate) sprints: Vec<Value>,
    /// The items of `open_questions`, the longest wait first.
    pub(crate) questions: Vec<Value>,
    /// The `code` and `message` every call fails with, when set.
    pub(crate) failure: Option<(String, String)>,
}

/// The product `product:<name>` with one project and `issues` open issues.
pub(crate) fn product(name: &str, issues: usize) -> Value {
    let issues: Vec<Value> = (1..=issues)
        .map(|n| {
            json!({"ref": format!("issue:{n}"), "title": format!("Issue {n} of {name}"),
                   "kind": "feature", "priority": "P2"})
        })
        .collect();
    json!({"ref": format!("product:{name}"), "title": name, "projects": [name], "issues": issues})
}

/// The sprint `sprint:<number>` in `status`.
pub(crate) fn sprint(number: u64, status: &str) -> Value {
    json!({"ref": format!("sprint:{number}"), "goal": "A customer can pay by card.",
           "status": status, "opened_at": "2030-01-02T03:04:05Z",
           "progress": {"met": 1, "total": 2, "share": 0.5}})
}

/// The running fake.
pub(crate) struct FakeUmmanu {
    /// The MCP server under it.
    pub(crate) server: FakeMcp,
    /// What it answers from; a change shows at the next call.
    pub(crate) board: Arc<Mutex<Board>>,
}

impl FakeUmmanu {
    /// A fake answering from `board`.
    pub(crate) fn start(board: Board) -> Self {
        let board = Arc::new(Mutex::new(board));
        let tools: [(&str, Tool); 3] = [
            ("open_questions", open_questions),
            ("list_sprints", list_sprints),
            ("list_products", list_products),
        ];
        let listed = tools.map(|(name, _)| json!({"name": name}));
        let mut spec = Spec {
            capabilities: json!({"tools": {}}),
            bearer: Some(TOKEN.to_owned()),
            stateless: true,
            streams: true,
            ..Spec::new(listed.to_vec())
        };
        for (name, answer) in tools {
            let board = Arc::clone(&board);
            let made = move |arguments: &Value| {
                let board = board.lock().expect("board");
                match &board.failure {
                    Some((code, message)) => {
                        tool_result(&json!({"code": code, "message": message}), true)
                    }
                    None => tool_result(&answer(&board, arguments), false),
                }
            };
            spec = spec.reply(name, Reply::Made(Arc::new(made)));
        }
        Self {
            server: FakeMcp::start(spec),
            board,
        }
    }
}

/// A `paseka.toml` in `dir` with ummanu at `url` and an empty stash.
pub(crate) fn config(dir: &Scratch, url: &str) -> PathBuf {
    let path = dir.path("paseka.toml");
    let text = format!(
        "[ummanu]\nurl = \"{url}\"\n[stash]\ndir = \"{}\"\n",
        dir.path("stash").display()
    );
    fs::write(&path, text).expect("write the config");
    path
}

/// Saves `token` in the stash of [`config`] as `/secret` does.
pub(crate) fn save_token(dir: &Scratch, token: &str) {
    let secret = Secret {
        name: "UMMANU_TOKEN".to_owned(),
        comment: String::new(),
        value: token.to_owned(),
    };
    Store::new(dir.path("stash"))
        .put(&secret, 1)
        .expect("put the token");
}

/// The result of a tool call that answers `document`.
fn tool_result(document: &Value, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": document.to_string()}],
        "structuredContent": document,
        "isError": is_error,
    })
}

fn open_questions(board: &Board, _: &Value) -> Value {
    json!({"questions": board.questions})
}

fn list_sprints(board: &Board, arguments: &Value) -> Value {
    let status = arguments["status"].as_str().unwrap_or("open");
    let listed: Vec<Value> = board
        .sprints
        .iter()
        .filter(|sprint| status == "all" || sprint["status"] == status)
        .cloned()
        .collect();
    let (sprints, left_out) = cut(&listed, arguments);
    json!({"sprints": sprints, "left_out": left_out})
}

fn list_products(board: &Board, arguments: &Value) -> Value {
    let products: Vec<Value> = board
        .products
        .iter()
        .map(|product| {
            let issues = product["issues"].as_array().expect("issues");
            let (issues, left_out) = cut(issues, arguments);
            let mut product = product.clone();
            product["issues"] = issues.into();
            product["issues_left_out"] = left_out.into();
            product
        })
        .collect();
    json!({"products": products})
}

/// The first `limit` of `arguments` of `items`, and how many it leaves out.
fn cut(items: &[Value], arguments: &Value) -> (Vec<Value>, usize) {
    let limit = arguments["limit"].as_u64().map_or(DEFAULT_LIMIT, |limit| {
        usize::try_from(limit).expect("limit")
    });
    let kept = items.len().min(limit);
    (items[..kept].to_vec(), items.len() - kept)
}
