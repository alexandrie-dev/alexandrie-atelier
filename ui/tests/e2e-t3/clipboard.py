#!/usr/bin/env python3
"""Check native Ctrl+V with image and text clipboard owners on Linux."""

import argparse
import base64
import os
from pathlib import Path
import select
import shlex
import shutil
import subprocess
import sys
import tempfile

from run import Harness, terminate_owned, wait_until


PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg=="
)
TEXT = "Харнесс paste survives"


def clipboard_event(owner, event):
    assert owner.stdout is not None
    readable, _, _ = select.select([owner.stdout], [], [], 5)
    if not readable or owner.stdout.readline().strip() != event:
        raise RuntimeError(f"Clipboard helper did not report {event}")


def clipboard_owner(executable, *args, observed=False):
    owner = subprocess.Popen([str(executable), *map(str, args)], stdout=subprocess.PIPE, text=True)
    try:
        clipboard_event(owner, "clipboard-ready")
    except Exception:
        terminate_owned(owner)
        raise
    if not observed:
        owner.stdout.close()
    return owner


def run_window(args):
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    qa = args.qa_dir
    args.display = os.environ["DISPLAY"]
    harness = Harness(args, Atspi)
    image = qa / "sample.png"
    image.write_bytes(PNG)

    clipboard = None
    with (qa / "logs/window.log").open("w", encoding="utf-8") as log:
        app = subprocess.Popen([str(args.desktop)], stdout=log, stderr=log)
        try:
            wait_until(harness._discover_app, 30, "isolated HoH window")
            wait_until(lambda: harness.find(role="push button", name="Start"), 20, "Start")
            harness.press("Start", role="push button", name="Start")

            def editor():
                return harness.find(role="entry", pattern=r"^Message")

            def onboarding_complete():
                if editor():
                    return True
                label = "Start without a project"
                if harness.find(role="push button", name=label):
                    harness.press(label, role="push button", name=label)
                return False

            wait_until(onboarding_complete, 20, "chat composer after onboarding")

            def submit_enabled():
                button = harness.find(role="push button", name="Submit message")
                if button is None:
                    return None
                return button.get_state_set().contains(Atspi.StateType.ENABLED)

            def focus_composer():
                node = wait_until(editor, 20, "chat composer")
                x, y, width, height = harness.extent(node)
                subprocess.run(
                    ["xdotool", "windowfocus", "--sync", harness.window_id(), "mousemove",
                     str(x + min(width // 2, 20)), str(y + min(height // 2, 15)), "click", "1"],
                    check=True,
                )

            clipboard = clipboard_owner(qa / "clipboard-owner", image)
            attachment = {"role": "push button", "name": "Remove clipboard.png"}
            # In the Russian XKB layout the V key produces Cyrillic_em. Sending
            # "v" there with xdotool would temporarily add a Latin keysym.
            for layout, key in [("us", "v"), ("ru", "Cyrillic_em")]:
                subprocess.run(["setxkbmap", "-layout", layout], check=True)
                focus_composer()
                assert not harness.find_all(**attachment), "the draft already has a clipboard image"
                harness.xkey(f"ctrl+{key}")
                wait_until(
                    lambda: len(harness.find_all(**attachment)) == 1,
                    10,
                    f"one PNG attachment from the mixed clipboard with the {layout} layout",
                )
                print(f"PASS: native Ctrl+V attached the PNG with the {layout} layout", flush=True)
                harness.press("remove pasted image", **attachment)
                wait_until(lambda: not harness.find_all(**attachment), 5, "pasted image removed")

            terminate_owned(clipboard)
            def clipboard_text():
                return subprocess.check_output(
                    [str(qa / "clipboard-owner"), "--read-text"], timeout=2, text=True
                )

            for layout, key in [("us", "v"), ("ru", "Cyrillic_em")]:
                wait_until(lambda: submit_enabled() is False, 5, "empty composer")
                clipboard = clipboard_owner(
                    qa / "clipboard-owner", "--observed-text", TEXT, observed=True
                )
                subprocess.run(["setxkbmap", "-layout", layout], check=True)
                focus_composer()
                harness.xkey(f"ctrl+{key}")
                clipboard_event(clipboard, "clipboard-text-read")
                wait_until(submit_enabled, 5, "pasted text is ready to send")
                # The editor may not expose its text through AT-SPI. Replace the
                # original clipboard before copying, so a no-op cannot pass.
                terminate_owned(clipboard)
                clipboard = clipboard_owner(
                    qa / "clipboard-owner", "--text", "Clipboard copy sentinel"
                )
                assert clipboard_text() == "Clipboard copy sentinel"
                subprocess.run(["setxkbmap", "-layout", "us"], check=True)
                harness.xkey("ctrl+a", "ctrl+c")
                def copied_expected_text():
                    copied = clipboard_text()
                    assert copied == TEXT, f"Clipboard after Ctrl+C: {copied!r}"
                    return True

                wait_until(copied_expected_text, 10, f"copied draft with the {layout} layout")
                assert not harness.find_all(**attachment), "text paste restored an old image"
                print(f"PASS: native Ctrl+V pasted only text with the {layout} layout", flush=True)
                harness.xkey("ctrl+a", "BackSpace")
                wait_until(lambda: submit_enabled() is False, 5, "cleared composer")
                terminate_owned(clipboard)
            payload = qa / "payload.txt"
            payload.write_text("Большой текст из буфера обмена.\n" * 5600, encoding="utf-8")
            clipboard = clipboard_owner(
                qa / "clipboard-owner", "--observed-text-file", payload, observed=True
            )
            focus_composer()
            harness.xkey("ctrl+v")
            clipboard_event(clipboard, "clipboard-text-read")
            wait_until(
                lambda: harness.find(pattern=r"pasted-text\.txt"), 10, "pasted text draft"
            )
            harness.xkey("End")
            subprocess.run(["xdotool", "type", " Summarize the attachment."], check=True)
            wait_until(submit_enabled, 10, "pasted text is ready to send")
            card = {"role": "push button", "prefix": "Open "}
            previous_cards = harness.find_all(**card)
            harness.press("submit message", role="push button", name="Submit message")

            def new_card():
                cards = [node for node in harness.find_all(**card) if node not in previous_cards]
                return cards[0] if len(cards) == 1 else None

            attachment_card = wait_until(new_card, 20, "attachment conversation card on Home")
            harness.press("open attachment conversation card", root=attachment_card, **card)
            full_conversation = {"role": "push button", "pattern": r"^Open .+ in full conversation$"}
            wait_until(lambda: harness.find(**full_conversation), 20, "open full conversation button")
            harness.press("open full conversation", **full_conversation)
            wait_until(
                lambda: not harness.find(**full_conversation)
                and harness.find(role="push button", pattern=r"^File attachment, Pasted text,"),
                20,
                "pasted text chip in the conversation",
            )
            print("PASS: native Ctrl+V sent 320 KB as Pasted text", flush=True)
        finally:
            try:
                if harness.app is not None:
                    harness.dump("clipboard")
            finally:
                terminate_owned(clipboard)
                terminate_owned(app)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["desktop", "engine", "codex-stub"]:
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--qa-dir", type=Path)
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.inside:
        run_window(args)
        return 0

    for name in ["desktop", "engine", "codex_stub"]:
        path = getattr(args, name).resolve()
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f"{path} must be an executable file")
        setattr(args, name, path)
    if args.qa_dir is None:
        qa = Path(tempfile.mkdtemp(prefix="hoh-clipboard-"))
    else:
        qa = args.qa_dir.resolve()
        qa.mkdir(mode=0o700)
    print(f"QA logs: {qa}", flush=True)
    for name in ["bin", "home/Documents", "logs", "runtime", "services", "shots"]:
        (qa / name).mkdir(mode=0o700, parents=True)
    (qa / "bin/codex").symlink_to(args.codex_stub)
    shutil.copy2("/usr/share/dbus-1/services/org.a11y.Bus.service", qa / "services")
    bus = qa / "bus.conf"
    bus.write_text(
        '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" '
        '"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n'
        '<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>'
        '<auth>EXTERNAL</auth><servicedir>services</servicedir>'
        '<policy context="default"><allow send_destination="*" eavesdrop="true"/>'
        '<allow eavesdrop="true"/><allow own="*"/></policy></busconfig>\n',
        encoding="utf-8",
    )
    gtk = subprocess.check_output(["pkg-config", "--cflags", "--libs", "gtk+-3.0"], text=True)
    source = Path(__file__).resolve()
    subprocess.run(
        ["cc", str(source.with_name("clipboard-owner.c")), "-o", str(qa / "clipboard-owner"),
         *shlex.split(gtk)],
        check=True,
    )
    lock = Path.home() / ".cache/hoh-build/xvfb.lock"
    lock.parent.mkdir(parents=True, exist_ok=True)
    env = {
        "HOME": str(qa / "home"),
        "PATH": f"{qa / 'bin'}:{os.defpath}",
        "HOH_ENGINE_PATH": str(args.engine),
        **{f"XDG_{key.upper()}_HOME": str(qa / key)
           for key in ["cache", "config", "data", "state"]},
        "XDG_RUNTIME_DIR": str(qa / "runtime"),
        "LANG": "C.UTF-8",
        "GDK_BACKEND": "x11",
        "GTK_MODULES": "gail:atk-bridge",
        "GTK_USE_PORTAL": "0",
        "GIO_USE_VFS": "local",
        "NO_AT_BRIDGE": "0",
        "WEBKIT_DISABLE_COMPOSITING_MODE": "1",
        "LIBGL_ALWAYS_SOFTWARE": "1",
        "PULSE_SERVER": "unix:/nonexistent",
    }
    return subprocess.run(
        ["flock", "-w", "20", str(lock), "timeout", "-k", "5", "85",
         "dbus-run-session", f"--config-file={bus}", "--", "xvfb-run", "-a", "-s",
         "-screen 0 1280x860x24 -nolisten tcp", sys.executable, "-B", str(source), "--inside",
         "--qa-dir", str(qa), "--desktop", str(args.desktop), "--engine", str(args.engine),
         "--codex-stub", str(args.codex_stub)],
        cwd=qa, env=env,
    ).returncode


if __name__ == "__main__":
    raise SystemExit(main())
