# ADR-0204: The assistant as the product owner of ummanu, through ummanu's MCP server

Status: accepted
Date: 2026-12-31
Affects: crates/engine, crates/core, contract:C9
Relates to: ADR-0015 section 3 (the engine's MCP client and its loopback rule), ADR-0128 (the stash),
ADR-0140 (background sessions), ADR-0189 section 11 (a second binary of the engine's package and its
hive series), ADR-0027 (the engine's size)

## Context

An owner who runs both Paseka and ummanu wants one assistant. ummanu, a pipeline of coding agents,
lets a program act as its product owner: the program reads the board, settles the questions of
sprints and opens sprints through an MCP server for external product owners. Its contract is the page
`docs/operations/external-po.md` of pasekahq/ummanu, read at commit
`ce780ffa1e994a6cd8f3035146752b55b0f933ce`: Streamable HTTP on loopback, a bearer token per client, no
session, `401` for a refused token and a failed call as a tool error with `{code, message}`. The human
owner stays above the client: a change of a sprint's goal, money, deleted data and a production the
sprint does not allow are theirs to decide.

`paseka-engine` idles at 3,936 kB of its 4,096 kB budget, and an owner's chat must work the same
whether ummanu runs or not.

## Decision

Paseka is an ordinary client of that server and uses nothing the page does not describe. Each section
says what of it is implemented; the rest binds the later parts of the integration.

### 1. One switch

The integration is on exactly when `[ummanu] url` is set. Without it no tool, prompt text, process,
schedule or connection of it exists.

C9 `[ummanu]` has two keys. `url` is the address of the server, plain `http` on a loopback host under
the rule and with the refusal of `engine.mcp.<server>.url`; a server on another host is reached through
an SSH tunnel. `secret` names the stash entry with the token, `UMMANU_TOKEN` by default. No key holds the
token: the owner sends it with `/secret`. Implemented.

### 2. One process, no daemon

`paseka-ummanu` is the only new process, a binary of the `paseka-engine` package (module `ummanu`),
released and installed beside `paseka-engine`, static and at most 2,097,152 bytes. The engine's binary
shares the settings, the client and the lines that explain a refusal, and never runs the check.

- `paseka-ummanu check [--config PATH]` reads the token from the stash, calls `list_products` and
  `list_sprints` on one session within 10 s in all and prints one line on stdout with the address and
  the numbers of products and open sprints. Implemented.
- A failed check exits 1 with one line on stderr that names the reason and what to do: the integration is
  not set up, the stash cannot be read or lacks the entry, nothing answers at the address, the deadline
  passed, the token is refused, something else than ummanu's server answers, or a tool error with its
  code and message. A usage error or a refused config exits 2. Implemented.
- The token is in no output. The check prints no text of the server but the code and the message of a
  tool error, with the token and every credential shape masked, on one line and cut to 300 characters
  each. Implemented.
- `paseka-ummanu [run] [--config PATH]` looks at the board once (module `ummanu_run`): it calls
  `open_questions`, starts the turns of section 3 and prints one line, within 60 s in all.
  Implemented.
- A run that finds ummanu or the engine down, silent or stopping, or ummanu's board
  `backend_unavailable`, starts nothing more, says so in its line and exits 0: the next run picks the
  questions up. So does a run without `ummanu.url`. What somebody has to repair (a refused token,
  another server, a state file it cannot use, any other refusal) exits 1 with one line on stderr, a
  refused config 2. Implemented.
- A hive series starts the run. `paseka-ummanu register [--config PATH] [--cron EXPR]` makes it through
  the hive's CLI as `paseka-aims register` makes its own (ADR-0189 section 11, module `hive_series`),
  every ten minutes by default, with the delivery `local`. Its script is this binary, which the hive
  starts with no argument: that is `run`, with the config file of the dispatcher's environment.
  Repeated, `register` answers the same series; on another schedule it stops the series and makes the
  next. `paseka-ummanu unregister` stops it. `ummanu_series.json` beside `engine.journal` keeps its card,
  its schedule and the number of series stopped, and no run writes it. Implemented.
- Without `ummanu.url` `register` makes nothing: it stops a kept series and says so, or prints nothing,
  and exits 0. Without a hive it can use it exits 2 with one line that names the setting. Implemented.
- `deploy/bootstrap.sh` calls `register` after the goals' run's, under the same conditions. A failure is
  one line with the command to run by hand and leaves the install as it is. Implemented.

### 3. Where a question is answered

A question that waits for the client is answered in a background session of the engine, one session key
per sprint and one for the cards without a sprint, started over C6 `submit_turn` with no channel. So it
is never a turn of the owner's chat, and its text reaches no chat. `ummanu::session_key` makes the key and
`ummanu::is_sprint_session` recognises it, which gives the session its actions of section 4. Implemented:

- A run starts at most one turn in a session, for all its questions that are due, and none while the
  session has a turn running or queued.
- A question is due once for each wait, which its reference, `waiting_since` and
  `owner_answer_recorded` name, and again on the second run of the series after the last start while it
  still waits, three times in all: 20 minutes less a minute, since a run may begin a little early. A
  question that waits for the owner starts nothing.
- `ummanu_run.json` beside `engine.journal` counts the starts of the questions on the board. It is
  written after the engine took a turn, so a turn whose answer was lost may be started once more.
- The input begins as a background event does, so the archive and the night do not take it for the
  owner's words. It is a fixed text, the rules of ummanu's page in the assistant's terms, and a JSON
  list with the reference, kind, sprint, `touches_production` and `owner_answer_recorded` of each
  question. No title or other text of the board is in it: the assistant reads the card with the tool,
  which frames it as data.

### 4. How the engine reaches ummanu

The engine offers ummanu through one tool of its own, `ummanu`, which every turn has and which connects
only when it is called. ummanu is never listed in `engine.mcp_servers`: every turn waits for those
servers to connect, and a chat turn must not depend on ummanu. Implemented:

- The input is an `action`, the name of a tool of ummanu's server, and its `arguments`.
- The tool refuses an action the turn may not use before it connects. Every turn may use
  `open_questions`, `read_card`, `read_sprint`, `list_sprints` and `list_products`. A top-level owner
  turn and a turn of a sprint's session may also use `answer_decision`, `complete_operation`,
  `hand_to_owner`, `comment` and `file_issue`.
- The engine makes the `request_id` of a write from the session, the turn, the action and the arguments,
  so a call repeated in its turn is carried out once. After a lost answer, `backend_unavailable` or
  `internal_error` the error tells the model to repeat the call.
- A call takes at most 15 s, the closing of its session included, and ends when the turn is interrupted.
  A write without an answer says that its outcome is unknown and which action shows it.
- Every answer is framed as untrusted data, and the token is in no result.

### 5. The owner's words

Only a top-level owner turn may open a sprint, with the action `open_sprint`. Implemented.

Only a top-level owner turn may pass on the owner's answer. The quotation must be verbatim words of the
owner's message, which the engine checks, and the engine fills the message reference itself. Not
implemented: the tool has no `record_owner_answer` and its description says so.

### 6. What reaches the chat

A question for the owner and the end of a sprint reach the chat as owner inbox events derived from the
board, each with an id that makes it arrive once. Not implemented.

## Consequences

- An install without `[ummanu] url` gains one binary on disk and nothing that runs between installs.
- The MCP client of the engine tells a `401` from the other refusals, which the check needs; the texts
  the engine shows of a failed server are unchanged.
- Every call to ummanu waits for a server that may be behind a tunnel, so each caller bounds the whole
  exchange, not one request.
