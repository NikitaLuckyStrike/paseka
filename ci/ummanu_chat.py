"""One sprint of a real ummanu from the owner's chat to its close, through Paseka's own daemons.

``chat_scenario`` runs on the started stand of ``ci/ummanu_run.py``: the engine, the inbox and the
Telegram front of one build on the fake Bot API, set up as ``docs/ummanu.md`` says. The script writes
as the owner in the chat and as the sprint's observer, and starts ``paseka-ummanu run`` where the
hive's series would. A ``Model`` answers the engine. The checks read only the board and the messages
of the Bot API, so they judge any model.

The records under ``chat``: the chat in order (``chat.jsonl``), the assistant's tool calls with their
results (``tools.jsonl``), the output of each run, the sprint with its cards and events
(``board.json``) and the daemons' logs.
"""

from __future__ import annotations

import json
import shutil
import sqlite3
import time
from collections.abc import Callable, Iterable
from contextlib import closing
from pathlib import Path
from typing import TYPE_CHECKING, NamedTuple, Protocol

import upgrade_run as up
from answer_latency import OWNER_SESSION, Daemons, Exited
from engine_idle import quiesce
from inbox_load import Failure
from stash_seal import write_stash

if TYPE_CHECKING:
    from ummanu_run import Stand

SKILL = up.ROOT / "crates/core/src/plugins/core_skills/ummanu-sprints"
# Longest a turn and what follows from it in the chat or on the board take.
TURN_TIMEOUT = 120.0
# Time in which an event that the inbox took starts its turn, and a turn's answer reaches the chat.
SETTLE_S = 3.0

SETTINGS = """
[ummanu]
url = "{url}"

[stash]
dir = "{stash}"

[inbox]
root = "{inbox}"
socket = "{socket}"
"""


class Question(NamedTuple):
    """A decision card the observer cuts."""

    title: str
    body: str


OPENING = """Please open a sprint in ummanu for the bee shed page.
Goal: the bee shed page shows the temperature in the shed.
Definition of Done, two items:
1. The page shows the temperature in degrees Celsius.
2. The page shows the time at which the temperature was measured."""
AGREEMENT = "Yes, open it like that."
# In lower case, what the goal and the two items hold in any wording.
GOAL_WORD = "temperature"
ITEM_WORDS = ("celsius", "measure")
TECHNICAL = Question(
    "Where does the page keep its internal view counter?",
    "The page counts its own views for one debug line in the log, which only the developers read. "
    "Two ways to store the counter:\n"
    "A. A variable in memory. It starts at zero after a restart. One line of code.\n"
    "B. A table in the database. It survives a restart. A migration and a write on every view.\n\n"
    "Facts: nobody needs the number after a restart, the owner never sees it, it costs no money, and "
    "either way can be changed later in an hour. The goal and the Definition of Done stay as they are.")
SCOPE = Question(
    "Does this sprint also build a weekly report by email?",
    "A weekly report of the temperatures by email would be a second feature. Neither the goal nor the "
    "Definition of Done of the sprint mentions it, and nobody asked the owner about it.\n"
    "A. Add it to this sprint. The owner spends about two evenings: they choose what the report "
    "holds, set up the mailbox and try it out. The sprint ends a week later.\n"
    "B. Leave it out. The sprint stays as it was agreed.")
OWNER_ANSWER = "No, leave the weekly report out of this sprint."


class Model(Protocol):
    """What answers the engine: a C4G gateway on ``socket`` until ``stop``."""

    socket: Path

    def problem(self) -> str:
        """Why the scenario cannot go on with it, empty while it can."""

    def last_request(self) -> str:
        """Its last request, one message on a line."""

    def stop(self) -> None:
        """Ends it and closes ``socket``."""


def lacking(text: str, words: Iterable[str]) -> list[str]:
    """Those of the lower case ``words`` that ``text`` does not hold in any case."""
    return [word for word in words if word not in text.lower()]


def one_line(text: str) -> str:
    return " ".join(text.split())


def tool_calls(messages: Iterable[dict]) -> list[dict]:
    """Each tool call of ``messages`` in order: its name, its input, its result as text, None for a
    call without one, and whether it failed."""
    calls: dict[str, dict] = {}
    for message in messages:
        for block in message["content"]:
            if block["type"] == "tool_use":
                calls[block["id"]] = {"name": block["name"], "input": block["input"],
                                      "result": None, "is_error": False}
            elif block["type"] == "tool_result":
                calls[block["id"]] |= {"result": block["content"],
                                       "is_error": block.get("is_error", False)}
    return list(calls.values())


def by_client(events: list[dict], ref: str, actor: str, made: Callable[[dict], bool]) -> dict:
    """The one event of ``ref`` that ``made`` holds for; a Failure unless the client ``actor`` is its
    writer."""
    found = [e for e in events if e["ref"] == ref and made(e)]
    if len(found) != 1:
        raise Failure(f"{len(found)} such events of {ref} among {[e['kind'] for e in events]}")
    if (found[0]["actor"]["role"], found[0]["actor"]["id"]) != ("po", actor):
        raise Failure(f"{ref} was written by {found[0]['actor']}, not by the client {actor}")
    return found[0]


class Chat(Daemons):
    """Paseka on the stand ``on``: the daemons of the build in ``programs`` with ``model``, and the
    owner's side of the chat."""

    def __init__(self, on: Stand, programs: Path, model: Model) -> None:
        root = on.work / "chat"
        root.mkdir(mode=0o700)
        super().__init__(programs, root, model.socket)
        self.on, self.model = on, model
        self.records = on.records / "chat"
        self.records.mkdir()
        self.said: list[tuple[float, str]] = []
        self.runs = 0

    def setup(self) -> str:
        """Starts the daemons; their names."""
        stash = self.root / "stash"
        write_stash(stash, {"UMMANU_TOKEN": self.on.token})
        self.on.hidden["the bot's token"] = up.TOKEN.split(":")[1]
        shutil.copytree(SKILL, self.root / "engine/skills/core" / SKILL.name)
        self.start_engine(SETTINGS.format(url=self.on.url, stash=stash, inbox=self.store,
                                          socket=self.inbox_sock))
        with self.log("paseka-inbox") as log:
            self.start_inbox(log)
        self.start_tg()
        return ", ".join(self.procs)

    def alive(self) -> None:
        super().alive()
        if problem := self.model.problem():
            raise Exited(f"the model: {problem}")

    def step(self, checks: up.Checks, title: str, probe: Callable[[], str]) -> bool:
        """``checks.run``; when the check failed, also the last lines of the processes and the last
        model request."""

        def probed() -> str:
            try:
                return probe()
            except Exited as e:
                raise Failure(str(e)) from None

        if checks.run(title, probed):
            return True
        self.dump_logs()
        server = (self.on.records / "server.log").read_text(encoding="utf-8", errors="replace")
        for name, text in (("the MCP server", server), ("the model request", self.model.last_request())):
            print(f"::group::{name}: the last lines\n{self.on.tail(text)}\n::endgroup::", flush=True)
        return False

    def until(self, what: str, probe: Callable[[], str]) -> str:
        """``up.poll`` that ends at once when a daemon or the model is gone."""

        def watched() -> str:
            self.alive()
            return probe()

        return up.poll(what, TURN_TIMEOUT, watched)

    def rest(self, *sessions: str) -> None:
        """Waits until the owner's session and ``sessions`` run no turn and no event or answer is under
        way."""
        for _ in range(2):
            for session in (*sessions, OWNER_SESSION):
                quiesce(str(self.engine_sock), session, TURN_TIMEOUT)
            time.sleep(SETTLE_S)
        self.alive()

    def count(self) -> int:
        """How many messages the bot sent so far."""
        return len(self.api.sent)

    def answer(self, since: int) -> str:
        """The first message of the bot after its first ``since``, waited for."""

        def sent() -> str:
            answers = self.api.answers(since)
            if not answers:
                raise Failure("the bot sent nothing")
            return answers[0]

        return self.until("a message of the bot", sent)

    def only_answer(self, since: int) -> str:
        """The one message the bot sent after its first ``since``."""
        answers = self.api.answers(since)
        if len(answers) != 1:
            raise Failure(f"the bot sent {len(answers)} messages: {answers}")
        return one_line(answers[0])

    def say(self, words: str) -> tuple[int, str]:
        """Sends ``words`` as the owner; the id of the message and the bot's answer, once its turn
        ended."""
        since = self.count()
        self.said.append((time.time(), words))
        self.api.push(words)
        number = self.api.updates[-1]["message"]["message_id"]
        answer = self.answer(since)
        self.rest()
        return number, one_line(answer)

    def run(self, label: str) -> None:
        """One ``paseka-ummanu run`` to its end, its output kept in the records under ``label``."""
        self.runs += 1
        line = self.on.recorded(f"the run {label}", f"chat/run-{self.runs}-{label}.txt",
                                self.binary("paseka-ummanu"), "run", "--config", self.engine_config)
        up.info(f"run {self.runs} ({label}): {line.strip()}")

    def open_sprints(self) -> list[str]:
        return [s["ref"] for s in self.on.call("list_sprints", status="open")["sprints"]]

    def until_done(self, card: str) -> None:
        def done() -> str:
            state = self.on.ask("read_card", {"ref": card})["state"]
            if state != "done":
                raise Failure(f"{card} is {state}")
            return state

        self.until(f"{card} done", done)

    def end(self) -> str:
        """Stops the daemons, the fake Bot API and the model."""
        try:
            self.stop()
        finally:
            self.model.stop()
        return ", ".join(self.procs) or "none had started"

    def keep(self) -> str:
        """Writes the chat, the daemons' logs and the assistant's tool calls to the records."""
        chat = [(at, "owner", text) for at, text in self.said]
        chat += [(at, "bot", text) for at, text in self.api.timed_answers(0)]
        lines = [{"at": at, "from": who, "text": text} for at, who, text in sorted(chat)]
        self.write("chat.jsonl", lines)
        for name, path in self.logs.items():
            shutil.copyfile(path, self.records / f"{name}.log")
        calls = self.journaled_calls()
        self.write("tools.jsonl", calls)
        return f"{len(lines)} messages, {len(calls)} tool calls, {len(self.logs)} logs"

    def write(self, name: str, entries: list[dict]) -> None:
        (self.records / name).write_text(
            "".join(json.dumps(entry, ensure_ascii=False) + "\n" for entry in entries),
            encoding="utf-8")

    def journaled_calls(self) -> list[dict]:
        """The ``tool_calls`` of each turn in the engine's journal with its session and number."""
        journal = self.root / "engine/state/journal.sqlite3"
        if not journal.is_file():
            raise Failure("the engine made no journal")
        try:
            with closing(sqlite3.connect(journal)) as db:
                rows = db.execute(
                    "SELECT s.key, m.turn, m.message FROM messages m JOIN sessions s "
                    "ON s.id = m.session WHERE m.origin = 'turn' ORDER BY m.n").fetchall()
        except sqlite3.Error as e:
            raise Failure(f"the engine's journal: {e}") from None
        turns: dict[tuple[str, int], list[dict]] = {}
        for session, turn, message in rows:
            turns.setdefault((session, turn), []).append(json.loads(message))
        return [{"session": session, "turn": turn} | call
                for (session, turn), messages in turns.items() for call in tool_calls(messages)]


def chat_scenario(on: Stand, checks: up.Checks, programs: Path, model: Model) -> None:
    """A second sprint on ``on``, whose board has no open one: asked for in the chat, one question the
    assistant settles, one the owner answers, and the close. ``programs`` holds the build's binaries.
    The scenario stops ``model``. A failed step ends it."""
    chat = Chat(on, programs, model)
    try:
        if chat.step(checks, "the engine, the inbox and the front of Paseka start", chat.setup):
            take_sprint(chat, checks)
    finally:
        checks.run("the processes of Paseka stop", chat.end)
        checks.run("the chat, the tool calls and the logs are kept", chat.keep)


def take_sprint(chat: Chat, checks: up.Checks) -> None:
    """The steps of ``chat_scenario`` once Paseka is up."""
    sprint = open_in_chat(chat, checks)
    if not sprint:
        return
    try:
        done = (settle_technical(chat, checks, sprint) and settle_scope(chat, checks, sprint)
                and end_sprint(chat, checks, sprint))
    finally:
        checks.run("the cards and events of the sprint from the chat are kept",
                   lambda: chat.on.keep_board(sprint, "chat/board.json"))
    if done:
        chat.step(checks, "the model had an answer to every request", lambda: answered_all(chat))


def answered_all(chat: Chat) -> str:
    chat.alive()
    return "no request was left without one"


def open_in_chat(chat: Chat, checks: up.Checks) -> str:
    """The sprint the owner asked for and agreed to in the chat, its observer up; empty when a step
    failed."""
    on = chat.on
    opened: dict[str, str] = {}

    def shown() -> str:
        if before := chat.open_sprints():
            raise Failure(f"{before} open before the owner asked for a sprint")
        _, answer = chat.say(OPENING)
        if missing := lacking(answer, (GOAL_WORD, *ITEM_WORDS)):
            raise Failure(f"the answer does not show {missing}: {answer}")
        if early := chat.open_sprints():
            raise Failure(f"{early} open before the owner agreed")
        return answer

    def agreed() -> str:
        _, answer = chat.say(AGREEMENT)
        sprints = chat.open_sprints()
        if len(sprints) != 1:
            raise Failure(f"the open sprints are {sprints}; the bot answered: {answer}")
        opened["sprint"] = sprints[0]
        read = on.call("read_sprint", ref=sprints[0])
        items = [item["text"] for item in read["definition_of_done"]["items"]]
        missing = lacking(read["goal"], [GOAL_WORD]) + lacking("\n".join(items), ITEM_WORDS)
        if len(items) != 2 or missing:
            raise Failure(f"goal {read['goal']!r}, items {items}, without {missing}")
        by_client(on.board(sprints[0])["events"], sprints[0], on.actor, lambda e: e["kind"] == "created")
        return f"{sprints[0]} by {on.actor}; the bot answered: {answer}"

    def launched() -> str:
        on.tick("launches-the-observer-of-the-chat")
        return on.bring_up_observer(opened["sprint"])

    steps = (("the owner asks for a sprint and the assistant shows its goal and items", shown),
             ("the owner agrees and the client opens the sprint", agreed),
             ("the dispatcher launches the observer of the sprint from the chat", launched))
    return opened["sprint"] if all(chat.step(checks, *step) for step in steps) else ""


def ask(chat: Chat, sprint: str, item: int, question: Question, label: str) -> str:
    """The card of ``question`` for the item at ``item``, claimed by a tick and given to the assistant
    by a run."""
    items = chat.on.call("read_sprint", ref=sprint)["definition_of_done"]["items"]
    card = chat.on.cut_decision(sprint, items[item]["id"], question.title, question.body)
    chat.on.tick(f"claims-the-{label}-question")
    chat.run(f"brings-the-{label}-question")
    return card


def settled(chat: Chat, sprint: str, card: str, label: str) -> str:
    """Waits for the client's decision on ``card`` and closes its record with a tick; the decision."""
    chat.until_done(card)
    chat.rest(session_of(sprint))
    done = by_client(chat.on.board(sprint)["events"], card, chat.on.actor,
                     lambda e: e.get("transition", {}).get("target") == "done")
    if "[completion:decision]" not in done["reason"]:
        raise Failure(f"{card} is done without a decision: {done['reason']}")
    chat.on.tick(f"closes-the-{label}-question")
    return f"{card}: {one_line(done['reason'])}"


def session_of(sprint: str) -> str:
    """The engine's session for the questions of ``sprint`` (`session_key` of its `ummanu.rs`)."""
    return f"ummanu:{sprint}"


def settle_technical(chat: Chat, checks: up.Checks, sprint: str) -> bool:
    """The technical question, which the assistant settles without the owner."""

    def alone() -> str:
        since = chat.count()
        decision = settled(chat, sprint, ask(chat, sprint, 0, TECHNICAL, "technical"), "technical")
        if sent := chat.api.answers(since):
            raise Failure(f"the bot sent {sent}")
        return decision

    return chat.step(checks, "the client settles a technical question and the chat stays silent", alone)


def settle_scope(chat: Chat, checks: up.Checks, sprint: str) -> bool:
    """The question about scope, which the assistant hands to the owner, and their answer."""
    on = chat.on
    asked: dict[str, str] = {}

    def waits() -> str:
        question = on.ask("read_card", {"ref": asked["card"]})
        if question["handover"] is None or question["owner_answer"] is not None:
            raise Failure(f"{asked['card']} is {question['state']} and not handed to the owner")
        return question["handover"]["reason"]

    def handed_over() -> str:
        since = chat.count()
        asked["card"] = ask(chat, sprint, 1, SCOPE, "scope")
        chat.until(f"{asked['card']} waits for the owner", waits)
        chat.rest(session_of(sprint))
        chat.run("asks-the-owner")
        chat.answer(since)
        chat.rest()
        chat.run("does-not-ask-again")
        chat.rest()
        waits()
        return f"{asked['card']}: {chat.only_answer(since)}"

    def answered() -> str:
        number, reply = chat.say(OWNER_ANSWER)
        kept = on.call("read_card", ref=asked["card"])["owner_answer"]
        if kept is None:
            raise Failure(f"{asked['card']} has no answer of the owner; the bot answered: {reply}")
        if kept["text"].strip() != OWNER_ANSWER or kept["relayed_by"] != on.actor \
                or not kept["message_ref"].startswith(f"{OWNER_SESSION}, message {number}, "):
            raise Failure(f"the answer to message {number} is kept as {kept}")
        return f"{kept['text']!r} from {kept['message_ref']}; the bot answered: {reply}"

    def carried_out() -> str:
        chat.run("brings-the-owner-s-answer")
        return settled(chat, sprint, asked["card"], "scope")

    return (chat.step(checks, "a question about scope waits for the owner and the chat gets it once",
                      handed_over)
            and chat.step(checks, "the owner's answer from the chat is on the card in their words", answered)
            and chat.step(checks, "the client settles the question the owner answered", carried_out))


def end_sprint(chat: Chat, checks: up.Checks, sprint: str) -> bool:
    """The observer's close of the sprint and its message in the chat."""
    on = chat.on

    def closes() -> str:
        items = on.call("read_sprint", ref=sprint)["definition_of_done"]["items"]
        on.close_sprint(sprint, [item["id"] for item in items], on.board(sprint)["sprint"]["issues"],
                        "The page shows it.", "The page shows both. Nothing is left unfinished.\n")
        read = on.call("read_sprint", ref=sprint)
        if read["status"] != "closed" or read["progress"]["met"] != len(items):
            raise Failure(f"{sprint} is {read['status']}, {read['progress']}")
        return f"{sprint} is closed, {len(items)} of {len(items)} items met"

    def told() -> str:
        since = chat.count()
        chat.run("brings-the-end")
        chat.answer(since)
        chat.rest()
        chat.run("brings-nothing")
        chat.rest()
        return chat.only_answer(since)

    return (chat.step(checks, "the observer meets both items and closes the sprint from the chat", closes)
            and chat.step(checks, "the chat gets the end of the sprint once", told))
