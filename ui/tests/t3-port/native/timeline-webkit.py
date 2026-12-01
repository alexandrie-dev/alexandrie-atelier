"""Run an inline local fixture in the system WebKitGTK with real X11 input."""

import json
import subprocess
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2

window = Gtk.Window()
window.set_default_size(700, 500)
view = WebKit2.WebView.new_with_context(WebKit2.WebContext.new_ephemeral())
window.add(view)
window.show_all()
exit_code = 1


def fail(error):
    print(f"WebKit timeline hover: {error}", file=sys.stderr, flush=True)
    Gtk.main_quit()


def evaluate(body, on_result):
    def done(widget, result, *_):
        try:
            value = widget.call_async_javascript_function_finish(result)
            on_result(json.loads(value.to_string()))
        except Exception as error:
            fail(error)

    view.call_async_javascript_function(
        body, -1, None, None, None, None, done
    )


def move_pointer(x, y):
    _, left, top = view.get_window().get_origin()
    subprocess.run(
        ["xdotool", "mousemove", str(round(left + x)), str(round(top + y))],
        check=True,
    )


def check_result(result):
    global exit_code
    if not result["opaque"]:
        raise RuntimeError("fixture iframe must retain its opaque sandbox origin")
    version = ".".join(map(str, (
        WebKit2.get_major_version(),
        WebKit2.get_minor_version(),
        WebKit2.get_micro_version(),
    )))
    print(json.dumps({"webkit": version, **result}), flush=True)
    exit_code = 0
    Gtk.main_quit()


def move_into_frame(point):
    move_pointer(point["x"], point["y"])
    evaluate(
        "await new Promise(requestAnimationFrame);"
        "await new Promise(requestAnimationFrame);"
        "return JSON.stringify(await window.checkTimelineHover());",
        check_result,
    )


def start_after_paint(_):
    move_pointer(20, 20)
    subprocess.run(["xdotool", "click", "1"], check=True)
    evaluate(
        "if (!window.prepareTimeline) throw new Error(window.fixtureError || 'fixture not loaded');"
        "return JSON.stringify(await window.prepareTimeline());",
        move_into_frame,
    )


def loaded(_, event):
    if event == WebKit2.LoadEvent.FINISHED:
        evaluate(
            "await new Promise(requestAnimationFrame);"
            "await new Promise(requestAnimationFrame);"
            "return true;",
            start_after_paint,
        )

view.connect("load-changed", loaded)
view.load_html(sys.stdin.read(), "http://localhost/")
GLib.timeout_add_seconds(20, lambda: fail("fixture timed out"))
Gtk.main()
sys.exit(exit_code)
