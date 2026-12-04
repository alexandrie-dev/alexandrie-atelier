"""Compare opening the shipped menus with one chat and with a populated sidebar in system WebKitGTK."""

import functools
import http.server
import json
import os
from pathlib import Path
from statistics import median
import threading

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2

here = Path(__file__).resolve().parent
ui = here.parents[2]
dist = Path(os.environ.get("HOH_T3_DIST", ui / "dist"))


class AppHandler(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path.partition("?")[0] == "/hoh-local/active":
            self.path = "/index.html"
        super().do_GET()

    def log_message(self, *_):
        pass


def measure(origin, chat_count):
    engine = (ui / "tests/chat/fake-engine.mjs").read_text().replace("export class", "class")
    fixture = (here / "menu-webkit.js").read_text()
    manager = WebKit2.UserContentManager()
    manager.add_script(WebKit2.UserScript.new(
        "(() => {" + engine + "\n" + fixture + "})();", WebKit2.UserContentInjectedFrames.TOP_FRAME,
        WebKit2.UserScriptInjectionTime.START, None, None,
    ))
    view = WebKit2.WebView(web_context=WebKit2.WebContext.new_ephemeral(), user_content_manager=manager)
    window = Gtk.Window()
    window.set_default_size(1440, 860)
    window.add(view)
    loop = GLib.MainLoop()
    results, errors = {}, []

    def measured(widget, result):
        try:
            results.update(json.loads(widget.call_async_javascript_function_finish(result).to_string()))
        except Exception as error:
            errors.append(error)
        loop.quit()

    def loaded(widget, event):
        if event == WebKit2.LoadEvent.FINISHED:
            widget.call_async_javascript_function(
                "return await window.measureAtelierMenus()", -1, None, None, None, None, measured
            )

    view.connect("load-changed", loaded)
    window.show_all()
    view.load_uri(f"{origin}/hoh-local/active?chats={chat_count}")
    timeout = GLib.timeout_add_seconds(45, loop.quit)
    loop.run()
    if GLib.MainContext.default().find_source_by_id(timeout):
        GLib.source_remove(timeout)
    window.destroy()
    if errors:
        raise errors[0]
    if not results:
        raise TimeoutError("WebKitGTK did not finish measuring the menus")
    return {name: median(samples) for name, samples in results.items()}


if __name__ == "__main__":
    if not (dist / "t3-assets").is_dir():
        raise SystemExit(f"Build the shipping UI first or set HOH_T3_DIST ({dist})")
    handler = functools.partial(AppHandler, directory=dist)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            origin = f"http://127.0.0.1:{server.server_port}"
            small, large = (measure(origin, count) for count in (1, 115))
        finally:
            server.shutdown()
    print(f"Median milliseconds to the next frame with the menu open: 1 chat {small}, 115 chats {large}", flush=True)
    for name in small:
        # Relative to the same machine and renderer, with frame scheduling headroom.
        if large[name] > max(2 * small[name], small[name] + 60):
            raise SystemExit(f"{name} opening time grew with unrelated chats")
