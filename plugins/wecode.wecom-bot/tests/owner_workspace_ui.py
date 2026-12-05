"""Exercise the installed local /plugins workflow in two ordinary TUI PTYs.

A private synthetic pre-upgrade owner stands in for a user's existing pairing.
No bot is started and no external credentials or models are used.
"""
import argparse
import asyncio
import hashlib
import json
import re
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


def accepted(root, *, exact=False):
    catalog = root / "packages" / ".wecode-managed-v1" / "catalog.sqlite"
    with sqlite3.connect(catalog.as_uri() + "?mode=ro", uri=True) as db:
        columns = "package, directory, binding, owner, source" if exact else "package, directory, binding"
        return db.execute(f"select {columns} from channel_workspaces_v1").fetchall()


def bot_key(bot):
    digest = hashlib.sha256()
    for part in (b"bot", bot.encode()):
        digest.update(len(part).to_bytes(8, "big"))
        digest.update(part)
    return "wb-bot-" + digest.hexdigest()


async def confirm_workspace_selection(tui, name):
    # Legacy state may be read but must obtain its real pairing reference
    # through the ordinary detail. This action does not start/re-pair the Bot.
    await tui.select(name, key="Tab")
    view = await tui.wait("本机设置")
    if "确认现有连接" in view:
        await tui.select("确认现有连接")
    else:
        tui.keys("Escape")
    await tui.wait("添加机器人")


def visible_number(view, name, *, project_row=True):
    tail = r"\s+·" if project_row else r"\s*$"
    match = re.findall(r"^\s*(\d+)\s+" + re.escape(name) + tail, view, re.MULTILINE)
    assert len(match) == 1, view
    return match[0]


async def choose(tui, window, previous=None, *, name=None, cancel=False):
    name = name or label(BOT, legacy=True)
    await confirm_workspace_selection(tui, name)
    await tui.select("添加机器人")
    await tui.wait("当前窗口的工作区")
    await tui.wait(window.name)
    await tui.wait("4  已配对机器人")
    tui.text("4")
    await tui.wait("选择机器人")
    view = await tui.wait(previous.name if previous else "尚未绑定工作区")
    tui.text("" if cancel else visible_number(view, name))
    await tui.wait("已结束本机设置")


async def allow_fixture_file_origin(tui, name):
    await tui.select("添加机器人")
    await tui.wait("6  已配对机器人：管理文件来源")
    tui.text("6")
    view = await tui.wait("序号（回车取消）")
    tui.text(visible_number(view, name, project_row=False))
    await tui.wait("输入新的来源")
    tui.text("https://media.example.test")
    await tui.wait("已结束本机设置")


def snapshot(path):
    stat = path.stat()
    return stat.st_dev, stat.st_ino, path.read_bytes()


async def repeat_owner_project(root, first, second, state, a, b, *, expect_previous):
    owner_name = label(BOT, legacy=True)
    sibling_name = "Fixture workspace B"
    sibling = state / "bots" / bot_key("workspace-fixture-b")
    sibling.parent.mkdir(mode=0o700)
    sibling.mkdir(mode=0o700)
    write(sibling / "settings.json", dict(version=1, bot_id="workspace-fixture-b",
          secret=DUMMY, private_user="fixture-owner-b", notify_completion=True))
    (sibling / "settings.json").chmod(0o600)
    write(sibling / "name.json", sibling_name)
    (sibling / "name.json").chmod(0o600)
    # Only synthetic author storage is seeded. Both grants are issued by the
    # actual installed host through the ordinary private menu.
    await second.wait(sibling_name)
    await choose(second, b, name=sibling_name)
    before_host = sorted(accepted(root, exact=True))
    assert len(before_host) == 2 and {Path(row[1]) for row in before_host} == {a, b}, before_host
    await allow_fixture_file_origin(first, owner_name)
    owner_a = state / "owner-project.json"
    owner_b = sibling / "owner-project.json"
    witness = state / "file-png-pairing.link"
    grant = state / "input-file-origins-v1.json"
    a_initial, b_initial, grant_initial = map(snapshot, (owner_a, owner_b, grant))
    assert a_initial == snapshot(witness)
    before_cancel = snapshot(owner_a)
    await choose(first, a, a, cancel=True)
    assert snapshot(owner_a) == before_cancel and sorted(accepted(root, exact=True)) == before_host
    await choose(first, a, a)
    same_object = snapshot(owner_a) == a_initial
    witness_kept = snapshot(owner_a) == snapshot(witness)
    assert same_object == witness_kept
    assert same_object != expect_previous, (same_object, expect_previous)
    assert snapshot(owner_a)[2] == a_initial[2]
    assert snapshot(grant) == grant_initial and snapshot(owner_b) == b_initial
    after_retry = snapshot(owner_a)
    assert sorted(accepted(root, exact=True)) == before_host
    await choose(second, b, a)
    assert snapshot(owner_a) == after_retry and snapshot(owner_b) == b_initial
    assert sorted(accepted(root, exact=True)) == before_host
    assert not (sibling / "desired.json").exists() and not (state / "background.enabled").exists()
    return dict(sameHostWorkspaceRows=2, repeatedChoicePreservedOwnerObject=same_object,
                originalPngWitnessStillMatchesOwnerRecord=witness_kept,
                hostOwnerSourceAndTicketStayedIdentical=True, filePolicyBytesUnchanged=True,
                siblingUnchanged=True, cancellationUnchanged=True,
                wrongWindowUnchanged=True, realWeComStarted=False,
                outboundChannelRequests=0, modelRequests=0)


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
        repeat = None
        if opts.repeat_owner_project:
            repeat = await repeat_owner_project(root, first, second, state, a.resolve(), b.resolve(),
                                                expect_previous=opts.expect_previous_rewrite)
        else:
            await choose(second, b, a)
            assert accepted(root) == old
        assert json.loads(ready.read_bytes())["generation"] == generation
        assert not (state / "background.enabled").exists()
        return dict(
            installed_package=seal, foreground_windows=2, fixture_existing_owner=True,
            registered_project="window-A", unchanged_after_other_window=True,
            same_background_generation=True, not_daemon_project=True, real_wecom_started=False,
            repeated_workspace=repeat,
        )
    finally:
        await close_private_windows(windows, base)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", default="wecode")
    parser.add_argument("--fixture-bin", type=Path, required=True)
    parser.add_argument("--repeat-owner-project", action="store_true",
                        help="verify an identical local workspace choice preserves the original file grant")
    parser.add_argument("--expect-previous-rewrite", action="store_true",
                        help="the frozen pre-fix author is expected to keep the host binding but break its file witness")
    options = parser.parse_args()
    if options.expect_previous_rewrite and not options.repeat_owner_project:
        parser.error("--expect-previous-rewrite requires --repeat-owner-project")
    options.fixture_bin = options.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-bot-local-project-") as scratch:
        result = asyncio.run(asyncio.wait_for(exercise(Path(scratch).resolve(), options), 110))
    print(json.dumps(result, ensure_ascii=False))
