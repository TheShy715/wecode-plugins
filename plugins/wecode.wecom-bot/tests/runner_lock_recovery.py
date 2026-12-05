"""An unelected managed author must not clear a Bot's requested start.

Use a fixture build of the real author with local synthetic peers and a private
disposable state directory. Run after building:
  python3 -B tests/runner_lock_recovery.py /absolute/path/to/wecode-wecom-bot
"""
import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import tempfile
import threading

from installed import row_target
from installed import BOT, DUMMY, MEMBER, Synthetic, dumped, sha
from legacy_migration import background, call, confirm_legacy, end
from notifications import Host


async def exercise(exe, version, state):
    host = Host()
    thread = threading.Thread(target=host.serve_forever, daemon=True)
    thread.start()
    peer = Synthetic()
    connections = 0

    async def connection(reader, writer):
        nonlocal connections
        connections += 1
        await peer.conn(reader, writer)

    server = await asyncio.start_server(connection, "127.0.0.1", 0)
    proc = None
    try:
        supplied = state / "settings.json"
        supplied.write_text(dumped({"version": 1, "bot_id": BOT, "secret": DUMMY,
                                    "private_user": MEMBER, "fixture_peer":
                                    f"127.0.0.1:{server.sockets[0].getsockname()[1]}"}))
        supplied.chmod(0o600)
        bot, = call(exe, state, "list")["value"]["bots"]
        bot = confirm_legacy(exe, state, bot)
        key = bot["bot_key"]
        started = call(exe, state, "start", **row_target(bot, "start"))
        assert started["status"] == "succeeded" and started["value"]["start_requested"]
        assert (state / "legacy-settings.json").is_file() and not supplied.exists()

        # Only this test's regular lock is unfit for the documented private
        # directory contract. No running process owns the lock.
        lock = state / "runner.lock"
        assert lock.is_file() and not lock.is_symlink()
        lock.chmod(0o640)
        marker = state / "background.enabled"
        desired = state / "desired.json"
        original = desired.read_bytes()
        original_settings = sha(state / "legacy-settings.json")
        assert marker.is_file()

        # Each absent-then-present marker verifies a real supervisor tick.
        # It is derived from desired; this does not change the start itself.
        # Startup itself requires the marker; use the barriers after Ready.
        proc = await background(exe, version, state, host.port)
        for reconciled in range(1, 3):
            marker.unlink(missing_ok=True)
            await peer.wait(lambda: marker.is_file() or not desired.is_file(),
                            f"runner reconciliation {reconciled}", 5)
            assert desired.is_file() and marker.is_file(), (
                "pre-election lock error revoked requested start", reconciled,
                desired.is_file(), marker.is_file(), connections,
            )
            assert desired.read_bytes() == original and connections == peer.auths == 0
        assert sha(state / "legacy-settings.json") == original_settings
        locked_connections = connections

        lock.chmod(0o600)
        await peer.wait(lambda: peer.auths == 1 and peer.last_ack is not None,
                        "original start subscribes after lock is readable", 5)
        await peer.wait(lambda: call(exe, state, "status", bot_key=key)["value"]["phase"] == "online",
                        "ordinary status confirms the selected Bot is online", 5)
        assert desired.read_bytes() == original and marker.is_file()
        assert connections == peer.auths == 1 and peer.error is None
        stop = call(exe, state, "stop", **row_target(bot, "stop"))
        assert stop["status"] == "succeeded" and stop["value"]["start_requested"] is False
        await peer.wait(lambda: not peer.clients, "ordinary Stop closes the only connection", 5)
        assert connections == peer.auths == 1 and host.sends == 0
        assert not desired.exists() and not marker.exists()
        assert sha(state / "legacy-settings.json") == original_settings
        await end(proc)
        proc = None
        return {"authorSha256": sha(exe),
                "packageVersion": version,
                "desiredBeforeAndAfterSha256": hashlib.sha256(original).hexdigest(),
                "observedReconciliationsWithInvalidPrivateLock": 2,
                "connectionsBeforeLockRestored": locked_connections,
                "connectionsAfterLockRestored": connections,
                "subscriptionsAfterLockRestored": peer.auths,
                "sameDesiredBytesUntilExplicitStop": True,
                "settingsUnchanged": True,
                "explicitStopClearedDesiredAndAggregateLease": True,
                "hostTaskSends": host.sends}
    finally:
        if proc is not None and proc.returncode is None:
            proc.stdin.close()
            try:
                await asyncio.wait_for(proc.wait(), 5)
            except asyncio.TimeoutError:
                proc.kill()
                await proc.wait()
        server.close()
        await server.wait_closed()
        for client in list(peer.clients):
            client.close()
        host.shutdown()
        host.server_close()
        thread.join(2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("author", type=Path)
    parser.add_argument("--package-version", default="0.1.12")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wecode-runner-lock-") as parent:
        state = Path(parent) / "state"
        state.mkdir(mode=0o700)
        report = asyncio.run(exercise(args.author.resolve(strict=True), args.package_version, state))
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
