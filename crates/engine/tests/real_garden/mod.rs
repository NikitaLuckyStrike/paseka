//! The `paseka-garden` daemon of this build for the engine's tests. A test crate uses it with
//! `mod fake_gateway; mod real_garden;`.

#![allow(dead_code, reason = "each test crate uses its own part of the module")]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use paseka_engine::garden::Client;
use paseka_engine::night::client;
use paseka_engine::policy::Origin;
use paseka_engine::tools::{Context, GardenPropose, GardenSearch, Interrupt, Registry};
use paseka_engine::wire::c7;
use serde_json::Value;

use crate::fake_gateway::Scratch;

/// The `paseka-garden` binary of this build: in the target directory that holds this test.
fn garden_binary() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|dir| dir.join("paseka-garden"))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no paseka-garden above {}; build the workspace (cargo test --workspace)",
                exe.display()
            )
        })
}

/// `paseka-garden serve` on a fresh store in a scratch directory, killed on drop.
pub(crate) struct Garden(Child);

impl Garden {
    /// Started in `dir` with the tables `tables` in its config, each ending with a blank line.
    pub(crate) fn start(dir: &Scratch, tables: &str) -> Self {
        let key = dir.path("producer.key");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&key)
            .unwrap()
            .write_all(&[0x5a; 32])
            .unwrap();
        let config = dir.path("garden.toml");
        fs::write(
            &config,
            format!(
                "[garden]\nstore = \"{}\"\nsocket = \"{}\"\nproducer_key_file = \"{}\"\n\n\
                 {tables}[inbox]\nsocket = \"{}\"\n",
                dir.path("garden.sqlite3").display(),
                dir.path("garden.sock").display(),
                key.display(),
                dir.path("inbox.sock").display(),
            ),
        )
        .unwrap();
        let mut child = Command::new(garden_binary())
            .args(["serve", "--config"])
            .arg(&config)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.starts_with("paseka-garden ready /"), "{line:?}");
        Self(child)
    }
}

/// Hands `record` of the garden in `dir` to the night's path: the edge accepts its fact, and the
/// judge finds that it supersedes the fact `old`, or gives no verdict; the id of the new fact.
pub(crate) fn processed(dir: &Scratch, record: &str, old: Option<&str>) -> String {
    let night = client::Garden::new(dir.path("garden.sock"));
    let decided = night
        .seedbed_done(&c7::SeedbedDoneRequest {
            items: vec![c7::SeedbedDoneItem {
                r#ref: record.into(),
                candidates: None,
            }],
        })
        .unwrap();
    let fact = decided.items[0].outcomes[0].fact_id.clone().unwrap();
    // A fact with nothing to compare it with enters at the take and is not listed.
    let waiting = night
        .reconcile_take(&c7::ReconcileTakeRequest {
            limit: None,
            after: None,
            hint: None,
        })
        .unwrap()
        .items;
    if waiting.is_empty() {
        assert_eq!(old, None, "{fact} has no hint");
        return fact;
    }
    let verdicts = old.map(|hint| c7::ReconcileVerdict {
        hint: hint.into(),
        relation: c7::ReconcileRelation::Supersedes,
        note: None,
    });
    let judged = night
        .reconcile_done(&c7::ReconcileDoneRequest {
            judge: "scripted".into(),
            items: vec![c7::ReconcileJudged {
                fact_id: fact.clone(),
                verdicts: verdicts.into_iter().collect(),
            }],
            stats: None,
        })
        .unwrap();
    for outcome in &judged.items[0].outcomes {
        assert_eq!(outcome.applied, c7::ReconcileApplied::Superseded);
    }
    fact
}

impl Drop for Garden {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The answer of `garden_propose` or `garden_search`, called as `name` with `input` in a turn of
/// the owner over the daemon started in `dir`.
pub(crate) fn owner_turn_call(dir: &Scratch, name: &str, input: Value) -> Value {
    let client = Client::new(dir.path("garden.sock"));
    let mut registry = Registry::new();
    registry
        .register(Box::new(GardenPropose::new(
            client.clone(),
            Origin::TopLevelOwner,
        )))
        .unwrap();
    registry
        .register(Box::new(GardenSearch::new(client)))
        .unwrap();
    let Value::Object(input) = input else {
        panic!("not an object: {input}")
    };
    let interrupt = Interrupt::new();
    let out = registry.execute(
        name,
        &input,
        Context {
            cwd: &dir.0,
            interrupt: &interrupt,
        },
    );
    assert!(!out.is_error, "{}", out.content);
    serde_json::from_str(&out.content).unwrap()
}
