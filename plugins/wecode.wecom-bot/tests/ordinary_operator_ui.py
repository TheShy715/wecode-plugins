"""Drive both installed native editors against the same synthetic recipient."""
import asyncio
import json
from time import monotonic_ns

from installed import write


async def journey(root, opts, tui, base, original, a, b, model):
    text_tui = "  本机明确发送 🪶\n两行和组合 e\u0301  "
    text_web = "只发送浏览器里的这一段 🪶"
    private = "PRIVATE-NATIVE-DRAFT-NOT-SENT"
    separate = "本窗尚未发出的独立消息"
    file = root / "operator-ui-probe.json"
    write(file, dict(base=base, sync=str(root), bot="Fixture A", firstReply=original,
                     text=text_web, artifacts=str(opts.artifacts) if opts.artifacts else None,
                     verifyRefined=opts.verify_refined))

    browser = await asyncio.create_subprocess_exec(
        "node", str(opts.ui_probe), str(file), stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE)

    async def signal(name):
        deadline = asyncio.get_running_loop().time() + 20
        while not (root / name).exists():
            assert browser.returncode is None, (await browser.communicate())[1].decode(errors="replace")
            assert asyncio.get_running_loop().time() < deadline, name
            await asyncio.sleep(.06)

    before = len(model.requests)
    try:
        await signal("web-operator-ready")
        await tui.wait("Tab 发到原聊天")
        tui.keys("-l", private)
        await tui.wait("Alt+R 发到原聊天")
        tui.keys("M-r")
        await tui.wait("发送到 Fixture A · 已绑定本人私聊")
        tui.mux("set-buffer", "-b", "synthetic-operator-text", text_tui)
        tui.mux("paste-buffer", "-p", "-b", "synthetic-operator-text", "-t", "fixture:0.0")
        await tui.wait("本机明确发送")
        assert len(a.notices) == len(b.notices) == 0
        tui.keys("Tab")
        armed = await tui.wait("Enter 发送文字")
        assert "Fixture A · 已绑定本人私聊" in armed
        ordinary_dock = next(line for line in armed.splitlines() if "── wecode" in line)
        ordinary_prompt_visible = "Enter 发送" in ordinary_dock
        if opts.verify_refined:
            assert "本机草稿 · 未发送" in ordinary_dock and not ordinary_prompt_visible, ordinary_dock
        if opts.artifacts:
            (opts.artifacts / "operator-review-tui.txt").write_text(armed)
        first = a.permit(text_tui)
        tui.keys("Enter")
        await a.wait_received(first)
        await tui.wait("原聊天已接收")
        assert first.ack_written
        tui.keys("Escape")
        await tui.wait(private)

        await signal("web-saw-tui-ack")
        await signal("web-operator-review")
        tui.keys("M-r")
        await tui.wait("发送到 Fixture A · 已绑定本人私聊")
        tui.keys("-l", separate)
        await tui.wait(separate)
        assert [len(peer.notices) for peer in (a, b)] == [1, 0]
        second = a.permit(text_web + "\n", ack="drop")
        write(root / "allow-web-explicit", True)
        await a.wait_received(second)
        frame_observed = monotonic_ns()
        await signal("web-own-unknown-visible")
        frame_to_visible_ms = round((monotonic_ns() - frame_observed) / 1_000_000)
        await signal("web-saw-own-unknown")
        assert not second.ack_written
        await tui.wait("暂未确认送达")
        tui.keys("Enter")
        await asyncio.sleep(.25)
        await tui.wait(separate)
        await tui.wait("n 已核对继续编辑")
        tui.keys("n")
        await tui.wait(separate)
        assert [len(peer.notices) for peer in (a, b)] == [2, 0]
        assert len(model.requests) == before
        tui.keys("Escape")
        await tui.wait(private)
        out, error = await asyncio.wait_for(browser.communicate(), 10)
        assert browser.returncode == 0, error.decode(errors="replace")
        for peer in (a, b):
            peer.assert_drained()
        return dict(browser=json.loads(out), tui_review_clearly_names_recipient=True,
                    native_unsent_draft_retained=True, exact_channel_frames=[2, 0],
                    native_unsubmitted_outbound_draft_survives_foreign_unknown=True,
                    unfocused_dock_advertised_enter=ordinary_prompt_visible,
                    frame_to_browser_unknown_observed_ms=frame_to_visible_ms,
                    ordinary_explicit_actions_new_model_requests=0,
                    original_model_requests=before, real_wecom=False, real_model=False)
    finally:
        if browser.returncode is None:
            browser.terminate()
            await browser.wait()
