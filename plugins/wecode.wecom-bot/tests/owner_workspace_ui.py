"""Exercise the installed local /plugins workflow in two ordinary TUI PTYs.

A private synthetic pre-upgrade owner stands in for a user's existing pairing.
No bot is started and no external credentials or models are used.
"""
import argparse
import asyncio
import json
import os
import sqlite3
import subprocess
import tempfile
from pathlib import Path
from types import SimpleNamespace
from urllib.error import HTTPError

from installed import BOT, DUMMY, MEMBER, api, binary_setup, port, write
from native_panel import Tui, label, open_plugins


async def close_private_windows(windows, base):
    """Keep the private profile on disk until its automatic host really exits."""
    if not windows:
        return
    for window in reversed(windows):
        try:
            window.keys("C-q")
        except subprocess.CalledProcessError:
            pass
    await asyncio.sleep(.4)
    for window in reversed(windows):
        window.close()
    deadline = asyncio.get_running_loop().time() + 40
    while True:
        try:
            api(base, "/api/health")
        except HTTPError:
            raise
        except OSError:
            return
        assert asyncio.get_running_loop().time() < deadline, "temporary App did not stop"
        await asyncio.sleep(.15)


def accepted(root):
    catalog = root / "packages" / ".wecode-managed-v1" / "catalog.sqlite"
    with sqlite3.connect(catalog.as_uri() + "?mode=ro", uri=True) as db:
        return db.execute("select package, directory, binding from channel_workspaces_v1").fetchall()


async def choose(tui, window, previous=None):
    await tui.select("添加机器人")
    await tui.wait("当前窗口的工作区")
    await tui.wait(window.name)
    await tui.wait("4  已配对机器人")
    tui.text("4")
    await tui.wait("选择机器人")
    await tui.wait(previous.name if previous else "尚未绑定工作区")
    tui.text("1")
    await tui.wait("已结束本机设置")


async def exercise(root, opts):
    home = root / "home"
    home.mkdir()
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "LANG", "TMPDIR", "LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    kit = json.loads(subprocess.check_output([opts.launcher, "plugin-kit"], env=env))
    launcher = Path(kit["app"]).parent / "wecode"
    _, profile, daemon_project, seal, base = binary_setup(
        root, opts.fixture_bin, launcher, SimpleNamespace(server_port=port()), 0, env, seed=False,
    )
    a, b = root / "window-A", root / "window-B"
    a.mkdir()
    b.mkdir()
    windows = []
    try:
        first = Tui(root, launcher, profile, env, cwd=a)
        windows.append(first)
        await first.wait("Ctrl+J")
        await open_plugins(first)
        await first.wait("添加机器人")
        # Reproduce the actual old private data shape, not a pre-issued host grant.
        folder = root / "packages" / ".wecode-managed-v1" / "data-v1"
        state, = (path for path in folder.iterdir() if path.is_dir())
        settings = state / "settings.json"
        write(settings, dict(version=1, bot_id=BOT, secret=DUMMY, private_user=MEMBER, notify_completion=True))
        settings.chmod(0o600)
        await first.wait(label(BOT, legacy=True))
        await choose(first, a)
        old = accepted(root)
        assert len(old) == 1 and old[0][:2] == ("wecode.wecom-bot", str(a.resolve())), old
        assert Path(old[0][1]) != daemon_project.resolve()
        ready = root / "launch-runtime" / "ready.json"
        generation = json.loads(ready.read_bytes())["generation"]

        # Both foreground processes share a live host, not a copy of its selection/DB.
        second = Tui(root, launcher, profile, env, "observer.sock", cwd=b)
        windows.append(second)
        await second.wait("Ctrl+J")
        await open_plugins(second)
        await second.wait(label(BOT, legacy=True))
        await choose(second, b, a)
        assert accepted(root) == old
        assert json.loads(ready.read_bytes())["generation"] == generation
        assert not (state / "background.enabled").exists()
        return dict(
            installed_package=seal, foreground_windows=2, fixture_existing_owner=True,
            registered_project="window-A", unchanged_after_other_window=True,
            same_background_generation=True, not_daemon_project=True, real_wecom_started=False,
        )
    finally:
        await close_private_windows(windows, base)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", default="wecode")
    parser.add_argument("--fixture-bin", type=Path, required=True)
    options = parser.parse_args()
    options.fixture_bin = options.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-bot-local-project-") as scratch:
        result = asyncio.run(asyncio.wait_for(exercise(Path(scratch).resolve(), options), 110))
    print(json.dumps(result, ensure_ascii=False))
