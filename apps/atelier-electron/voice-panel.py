"""Atelier's local layer-shell surface. Messages on stdin, user actions on stdout."""
import json
import math
import sys
import threading
import time

import cairo
import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GtkLayerShell", "0.1")
from gi.repository import Gdk, GLib, Gtk, GtkLayerShell as Layer, Pango

layered = Layer.is_supported()
window = Gtk.Window()
window.set_title("Atelier · Управление компьютером")
window.set_decorated(False)
window.set_resizable(False)
window.set_keep_above(True)
window.set_app_paintable(True)
screen = window.get_screen()
if screen.get_rgba_visual():
    window.set_visual(screen.get_rgba_visual())
if layered:
    Layer.init_for_window(window)
    Layer.set_namespace(window, "atelier-assistant")
    Layer.set_layer(window, Layer.Layer.OVERLAY)
    Layer.set_anchor(window, Layer.Edge.TOP, True)
    Layer.set_margin(window, Layer.Edge.TOP, 12)
    Layer.set_keyboard_mode(window, Layer.KeyboardMode.ON_DEMAND)
else:
    window.set_position(Gtk.WindowPosition.CENTER)
style = Gtk.CssProvider()
style.load_from_data(b"""
window {background: transparent;}
#shell { border:1px solid alpha(@theme_fg_color,.22); border-radius:20px;
  background:linear-gradient(to bottom, mix(@theme_bg_color,@theme_selected_bg_color,.14),@theme_bg_color);
  padding:10px 12px; color:@theme_fg_color; }
label,entry,button {font: 14px Sans;}
button {background:alpha(@theme_fg_color,.06);color:@theme_fg_color;border:none;box-shadow:none;
  text-shadow:none;border-radius:12px;min-height:32px;min-width:32px;padding:3px;}
button:hover {background:alpha(@theme_fg_color,.16);}
button:focus,entry:focus {box-shadow:inset 0 0 0 2px @theme_selected_bg_color;}
#hot {background:@theme_selected_bg_color;color:@theme_selected_fg_color;}
#stop {background:alpha(#ef5965,.20);padding:3px 8px;}
entry {background:alpha(@theme_base_color,.5);color:@theme_text_color;border:1px solid alpha(@theme_fg_color,.13);border-radius:12px;min-height:36px;padding:0 10px;}
#status {font-size:13px;font-weight:600;}
#caption {font-size:13px;}
""")
Gtk.StyleContext.add_provider_for_screen(screen, style, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

def emit(action, **args):
    print(json.dumps(dict(action=action, **args)), flush=True)

def box(vertical=False, spacing=8):
    return Gtk.Box(orientation=Gtk.Orientation.VERTICAL if vertical else Gtk.Orientation.HORIZONTAL, spacing=spacing)

def button(parent, icon, hint, fn, label=None):
    b = Gtk.Button(label=label)
    if icon:
        b.set_image(Gtk.Image.new_from_icon_name(icon, Gtk.IconSize.BUTTON))
    b.set_tooltip_text(hint)
    b.get_accessible().set_name(hint)
    b.connect("clicked", lambda *_: fn())
    parent.pack_start(b, False, False, 0)
    return b

def line(parent, name):
    label = Gtk.Label(xalign=0)
    label.set_name(name)
    label.set_ellipsize(Pango.EllipsizeMode.END)
    label.set_max_width_chars(1)
    parent.pack_start(label, True, True, 0)
    return label

def focus(active):
    if layered:
        Layer.set_keyboard_mode(window, Layer.KeyboardMode.ON_DEMAND if active else Layer.KeyboardMode.NONE)
    if not active:
        window.set_focus(None)
        if layered:
            GLib.timeout_add(60, lambda: Layer.set_keyboard_mode(window, Layer.KeyboardMode.ON_DEMAND))

def submit(*_):
    text = entry.get_text().strip()
    if text:
        entry.set_text("")
        focus(False)
        emit("send", text=text)

def leave():
    emit("exit")
    window.hide()

def clear_mark():
    global mark
    if mark:
        mark.destroy()
        mark = None
    clear.hide()

def draw_mark(data):
    global mark
    clear_mark()
    if not layered or not data:
        return
    mark = Gtk.Window()
    mark.set_app_paintable(True)
    mark.set_visual(screen.get_rgba_visual())
    Layer.init_for_window(mark)
    Layer.set_namespace(mark, "atelier-guidance")
    Layer.set_layer(mark, Layer.Layer.OVERLAY)
    Layer.set_keyboard_mode(mark, Layer.KeyboardMode.NONE)
    for edge in (Layer.Edge.TOP, Layer.Edge.BOTTOM, Layer.Edge.LEFT, Layer.Edge.RIGHT):
        Layer.set_anchor(mark, edge, True)
    def draw(widget, ctx):
        ctx.set_operator(cairo.OPERATOR_CLEAR)
        ctx.paint()
        ctx.set_operator(cairo.OPERATOR_OVER)
        w, h = widget.get_allocated_width(), widget.get_allocated_height()
        for item in data:
            x, y = item["x"] * w / 1000, item["y"] * h / 1000
            kind = item.get("kind")
            if kind in ("box", "arrow"):
                end_x, end_y = item["x2"] * w / 1000, item["y2"] * h / 1000
                if kind == "box":
                    ctx.rectangle(x, y, end_x - x, end_y - y)
                    x = (end_x + x) / 2
                    y = max(y, end_y)
                else:
                    angle = math.atan2(end_y - y, end_x - x)
                    ctx.move_to(x, y)
                    ctx.line_to(end_x, end_y)
                    for offset in (-0.56, 0.56):
                        ctx.move_to(end_x, end_y)
                        ctx.line_to(end_x - 20 * math.cos(angle + offset),
                                    end_y - 20 * math.sin(angle + offset))
            else:
                ctx.arc(x, y, 24, 0, math.tau)
            ctx.set_line_join(cairo.LINE_JOIN_ROUND)
            ctx.set_line_cap(cairo.LINE_CAP_ROUND)
            ctx.set_source_rgba(0.06, 0.1, 0.2, 0.8)
            ctx.set_line_width(7)
            ctx.stroke_preserve()
            ctx.set_source_rgb(0.32, 0.9, 1)
            ctx.set_line_width(4)
            ctx.stroke()
            if item.get("note"):
                ctx.set_font_size(16)
                s = item["note"]
                tw = ctx.text_extents(s).width
                tx = max(10, min(x - tw / 2, w - tw - 12))
                ty = y + 52 if y < h - 68 else y - 40
                if kind in ("box", "arrow"):
                    ty = y + 30 if y < h - 42 else y - 16
                ctx.rectangle(tx - 8, ty - 20, tw + 16, 29)
                ctx.set_source_rgba(0.05, 0.09, 0.18, 0.94)
                ctx.fill()
                ctx.move_to(tx, ty)
                ctx.set_source_rgb(1, 1, 1)
                ctx.show_text(s)
        return True
    mark.connect("draw", draw)
    mark.input_shape_combine_region(cairo.Region())
    mark.connect("map", lambda w: w.get_window().set_pass_through(True))
    mark.show_all()
    clear.show()

def prefs():
    options.set_visible(not options.get_visible())
    if options.get_visible():
        focus(True)
        instructions.grab_focus()
    else:
        focus(False)

def save_options(*_):
    speed = next(key for key, radio in speeds.items() if radio.get_active())
    emit("preferences", instructions=instructions.get_text(), speed=speed)
    prefs()

def position(side):
    if layered:
        Layer.set_anchor(window, Layer.Edge.LEFT, side == "left")
        Layer.set_anchor(window, Layer.Edge.RIGHT, side == "right")

def drag(_w, event):
    monitor = window.get_display().get_monitor_at_window(window.get_window())
    geo = monitor.get_geometry()
    delta = (event.x_root - geo.x) / geo.width
    position("left" if delta < .33 else "right" if delta > .67 else "center")

mark = None
shell = box(True)
shell.set_name("shell")
monitor = window.get_display().get_monitor(0)
width = monitor.get_geometry().width if monitor else 1280
shell.set_size_request(min(536, width - 32), -1)
window.add(shell)
top = box()
shell.pack_start(top, False, False, 0)
grip = Gtk.EventBox()
grip.add(Gtk.Image.new_from_icon_name("audio-input-microphone-symbolic", Gtk.IconSize.MENU))
grip.set_tooltip_text("Перетащи панель к краю экрана")
grip.add_events(Gdk.EventMask.BUTTON_PRESS_MASK | Gdk.EventMask.BUTTON_RELEASE_MASK)
grip.connect("button-release-event", drag)
top.pack_start(grip, False, False, 3)
status = line(top, "status")
status.set_text("Подключаюсь…")
clear = button(top, "edit-clear-symbolic", "Убрать подсказки", clear_mark)
button(top, "preferences-system-symbolic", "Скорость действий и инструкции", prefs)
stop = button(top, None, "Остановить задачу", lambda: emit("stop"), "Стоп")
stop.set_name("stop")
button(top, "window-close-symbolic", "Закрыть сеанс", leave)
row = box()
shell.pack_start(row, False, False, 0)
entry = Gtk.Entry()
entry.set_width_chars(6)
entry.set_placeholder_text("Что сделать на компьютере?")
entry.connect("activate", submit)
row.pack_start(entry, True, True, 0)
mic = button(row, "audio-input-microphone-symbolic", "Микрофон · Ctrl+D", lambda: emit("microphone"))
button(row, "go-up-symbolic", "Отправить", submit)
caption = line(shell, "caption")
caption.set_line_wrap(True)
caption.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
caption.set_lines(3)
caption.set_selectable(True)
options = box(True)
shell.pack_start(options, False, False, 0)
speed_row = box()
options.pack_start(speed_row, False, False, 0)
speed_row.pack_start(Gtk.Label(label="Скорость действий"), False, False, 0)
speeds = {}
for value, label in (("deliberate", "Медленно"), ("balanced", "Обычно"), ("fast", "Быстро")):
    radio = Gtk.RadioButton.new_with_label_from_widget(speeds.get("deliberate"), label)
    speeds[value] = radio
    speed_row.pack_start(radio, True, True, 0)
config_row = box()
options.pack_start(config_row, False, False, 0)
instructions = Gtk.Entry()
instructions.set_width_chars(6)
instructions.set_placeholder_text("Например, открывай сайты в Firefox")
instructions.connect("activate", save_options)
config_row.pack_start(instructions, True, True, 0)
button(config_row, "emblem-ok-symbolic", "Сохранить настройки", save_options)
last_escape = 0

def key(_w, e):
    global last_escape
    if e.keyval == Gdk.KEY_Escape:
        if time.monotonic() - last_escape < 1:
            emit("stop")
        last_escape = time.monotonic()
        focus(False)
        return True
    if e.state & Gdk.ModifierType.CONTROL_MASK and e.keyval in (Gdk.KEY_d, Gdk.KEY_Cyrillic_ve):
        emit("microphone")
        focus(False)
        return True
    return False

def reactivate(widget, event):
    focus(True)
    if layered:
        widget.grab_focus()
    return False

for field in (entry, instructions):
    field.connect("button-press-event", reactivate)
window.connect("key-press-event", key)
window.connect("delete-event", lambda *_: (leave(), True)[1])
window.show_all()
clear.hide()
options.hide()
caption.hide()
focus(False)

def update(state):
    status.set_text(state["status"])
    status.set_tooltip_text(state["status"])
    text = state.get("text", "")
    caption.set_text(text)
    caption.set_visible(bool(text))
    caption.set_tooltip_text(text)
    mic.set_name("hot" if state["mic"] else "muted")
    mic.set_image(Gtk.Image.new_from_icon_name("audio-input-microphone-symbolic" if state["mic"] else "microphone-sensitivity-muted-symbolic", Gtk.IconSize.BUTTON))
    mic.set_tooltip_text("Выключить микрофон" if state["mic"] else "Включить микрофон")
    if not options.get_visible():
        instructions.set_text(state.get("instructions", ""))
        speeds.get(state.get("speed"), speeds["balanced"]).set_active(True)
    if "marks" in state:
        draw_mark(state["marks"])
    return False

def messages():
    try:
        for raw in sys.stdin:
            GLib.idle_add(update, json.loads(raw))
    finally:
        GLib.idle_add(Gtk.main_quit)

threading.Thread(target=messages, daemon=True).start()
Gtk.main()
