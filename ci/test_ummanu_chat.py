"""Unit tests of ci/ummanu_chat.py's parts that need no stand: `python3 -m unittest ci.test_ummanu_chat`."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import ummanu_chat  # noqa: E402
from inbox_load import Failure  # noqa: E402


class ToolCalls(unittest.TestCase):
    def test_each_call_has_its_own_result_and_one_without_a_result_says_so(self):
        def use(number):
            return {"type": "tool_use", "id": f"c{number}", "name": "ummanu", "input": {"n": number}}

        messages = [
            {"role": "user", "content": [{"type": "text", "text": "Synthetic"}]},
            {"role": "assistant", "content": [use(1), use(2), use(3)]},
            {"role": "user", "content": [
                {"type": "tool_result", "id": "c2", "content": "refused", "is_error": True},
                {"type": "tool_result", "id": "c1", "content": "done"}]}]
        self.assertEqual(
            [(c["input"]["n"], c["result"], c["is_error"]) for c in ummanu_chat.tool_calls(messages)],
            [(1, "done", False), (2, "refused", True), (3, None, False)])


class ByClient(unittest.TestCase):
    def find(self, *events):
        return ummanu_chat.by_client(list(events), "stand-1", "paseka", lambda e: e["kind"] == "moved")

    def test_the_event_of_the_client_on_the_card_is_found(self):
        mine = {"ref": "stand-1", "kind": "moved", "actor": {"role": "po", "id": "paseka"}}
        others = [mine | {"ref": "stand-2"}, mine | {"kind": "commented"}]
        self.assertEqual(self.find(*others, mine), mine)

    def test_another_writer_and_a_missing_event_fail(self):
        foreign = {"ref": "stand-1", "kind": "moved", "actor": {"role": "observer", "id": "observer"}}
        for events in ([foreign], []):
            with self.subTest(events), self.assertRaises(Failure):
                self.find(*events)


if __name__ == "__main__":
    unittest.main()
