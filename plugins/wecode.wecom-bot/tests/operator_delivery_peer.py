"""Exact server-side observer for an installed native operator-delivery journey.

This augments installed.Synthetic; it never contacts WeCom, submits a host
operation, or synthesizes a host receipt. Call permit() before each intended
local send; the fixture fails an unplanned, wrong-body, or wrong-recipient
business frame. Drop an ACK only *after* receiving the actual frame.
"""
from collections import deque
from dataclasses import dataclass, field
import asyncio

from installed import MEMBER, Synthetic


@dataclass
class ExpectedDelivery:
    text: str
    ack: str
    received: asyncio.Event = field(default_factory=asyncio.Event)
    release: asyncio.Event = field(default_factory=asyncio.Event)
    wire_request: str | None = None
    generation: int | None = None
    ack_written: bool = False


class OperatorPeer(Synthetic):
    def __init__(self, *, bot, recipient=MEMBER, message_type="markdown"):
        assert "fixture." in bot and "fixture." in recipient
        assert message_type in {"markdown", "text"}
        super().__init__(bot=bot)
        self.recipient = recipient
        self.message_type = message_type
        self.expected = deque()
        self.deliveries = []
        self.seen_requests = set()

    def permit(self, text, *, ack="confirm"):
        assert ack in {"confirm", "reject", "drop", "hold"}
        expected = ExpectedDelivery(text, ack)
        self.expected.append(expected)
        return expected

    async def wait_received(self, expected, *, timeout=8):
        await self.wait(expected.received.is_set, "explicit original-recipient delivery", timeout)

    def assert_drained(self):
        assert self.error is None, self.error
        assert not self.expected, "the expected delivery was never seen by the peer"
        assert len(self.notices) == len(self.deliveries), "unplanned proactive frame"

    async def send(self, writer, obj, opcode=1):
        rid = obj.get("headers", {}).get("req_id", "") if isinstance(obj, dict) else ""
        if not rid.startswith("aibot_send_msg-") or "errcode" not in obj:
            await super().send(writer, obj, opcode)
            return

        # Synthetic.conn only reaches this branch after reading the full business
        # frame and appending its real body. Never derive output from submitted text.
        assert writer is self.active, "frame used a non-current synthetic connection"
        assert self.expected, f"unexpected outbound on {self.bot}"
        expected = self.expected[0]
        body = self.notices[-1]
        actual = {"chatid": self.recipient, "msgtype": self.message_type,
                  self.message_type: {"content": expected.text}}
        assert body == actual, (self.bot, body, actual)
        assert len(self.notices) == len(self.deliveries) + 1, "unobserved or duplicated frame"
        assert rid not in self.seen_requests, "reused wire request on an operator delivery"

        self.expected.popleft()
        self.seen_requests.add(rid)
        self.deliveries.append(expected)
        expected.wire_request = rid
        expected.generation = self.auths
        expected.received.set()
        if expected.ack == "drop":
            return
        if expected.ack == "hold":
            await asyncio.wait_for(expected.release.wait(), timeout=4)
        if expected.ack == "reject":
            obj = {**obj, "errcode": 45009}
        await super().send(writer, obj, opcode)
        expected.ack_written = True
