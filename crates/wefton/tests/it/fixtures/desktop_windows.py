"""Eight GTK3 windows for the section D desktop replay. Only libgtk is needed."""
import ctypes as c
from pathlib import Path
import sys

gtk = c.CDLL("libgtk-3.so.0")
P, S, I, D = c.c_void_p, c.c_char_p, c.c_int, c.c_double
callbacks = []


def call(name, *args, result=None):
    args = [I(x) if isinstance(x, int) else S(x.encode()) if isinstance(x, str) else x for x in args]
    f = getattr(gtk, "gtk_" + name)
    f.argtypes, f.restype = [type(x) for x in args], result
    return f(*args)


def new(name, *args):
    return P(call(name, *args, result=P))


def bind(child, event, fn):
    cb = c.CFUNCTYPE(I, P, P)(fn)
    callbacks.append(cb)
    gtk.g_signal_connect_data(child, S(event.encode()), cb, P(), P(), 0)


def add(box, widget):
    call("container_add", box, widget)
    return widget


def window(title):
    win = new("window_new", 0)
    call("window_set_title", win, title)
    return win, add(win, new("box_new", 1, 2))


def button(box, label, fn):
    b = add(box, new("button_new_with_label", label))
    bind(b, "clicked", lambda *_: (fn(), 0)[1])
    return b


def save(name, value):
    Path(name + ".txt").write_text(str(value))


call("init", P(), P())
job = Path(sys.argv[0]).stem
win, box = window(job)

if job == "partial":
    view = add(box, new("text_view_new"))
    call("text_buffer_set_text", new("text_view_get_buffer", view), "two", -1)
    locked = add(box, new("entry_new"))
    call("entry_set_text", locked, "locked")
    call("editable_set_editable", locked, 0)

    def block():
        dialog = new("dialog_new")
        call("window_set_transient_for", dialog, win)
        call("window_set_modal", dialog, 1)
        call("dialog_add_button", dialog, "Dismiss", 1)
        call("widget_show_all", dialog)

    button(box, "Block", block)
elif job == "loss":
    view = add(box, new("text_view_new"))
    buffer = new("text_view_get_buffer", view)
    call("text_buffer_set_text", buffer, "first\nsecond", -1)

    @c.CFUNCTYPE(I, P)
    def lose_line(_):
        call("text_buffer_set_text", buffer, "second", -1)
        return 0

    @c.CFUNCTYPE(I, P)
    def add_suffix(_):
        call("text_buffer_insert_at_cursor", buffer, "+", -1)
        return 0

    def changed(*_):
        count = call("text_buffer_get_char_count", buffer, result=I)
        if count == 13:
            gtk.g_timeout_add(I(50), lose_line, P())
        elif count == 7:
            gtk.g_timeout_add(I(50), add_suffix, P())
        return 0

    bind(buffer, "changed", changed)
elif job == "spins":
    grid = add(box, new("grid_new"))
    spins = [new("spin_button_new_with_range", D(1), D(100), D(1)) for _ in range(2)]
    for i, name in enumerate(["Width", "Height"]):
        call("grid_attach", grid, new("label_new", name), 0, i, 1, 1)
    for i in [1, 0]:
        call("grid_attach", grid, spins[i], 1, i, 1, 1)
    button(box, "Write", lambda: save("sizes", ",".join(
        str(call("spin_button_get_value_as_int", s, result=I)) for s in spins)))
elif job == "list":
    bar = add(box, new("menu_bar_new"))
    actions = new("menu_item_new_with_label", "Actions")
    call("menu_shell_append", bar, actions)
    menu = new("menu_new")
    call("menu_item_set_submenu", actions, menu)
    choose = new("menu_item_new_with_label", "Choose")
    call("menu_shell_append", menu, choose)
    fruits = add(box, new("list_box_new"))
    names = ["apple", "banana", "pear", "quince", "raspberry"]
    for name in names:
        add(fruits, new("label_new", name))

    def chosen(*_):
        row = new("list_box_get_selected_row", fruits)
        if row:
            save("chosen", names[call("list_box_row_get_index", row, result=I)])
        return 0
    bind(choose, "activate", chosen)
elif job == "options":
    tabs = add(box, new("notebook_new"))
    options = new("box_new", 1, 0)
    for content, name in [(new("label_new", "Settings"), "General"), (options, "Options")]:
        call("notebook_append_page", tabs, content, new("label_new", name))
    checks = {name: add(options, new("check_button_new_with_label", name))
              for name in ["backup", "encrypt", "notify"]}
    call("toggle_button_set_active", checks["notify"], 1)
    button(options, "Apply", lambda: save("flags", ",".join(
        k for k, b in checks.items() if call("toggle_button_get_active", b, result=I))))
elif job == "chooser":
    count = add(box, new("spin_button_new_with_range", D(1), D(100), D(1)))

    def choose():
        dialog = new("file_chooser_dialog_new", "Save as", win, 1, "Cancel", -6, "Save", -3, P())
        call("file_chooser_set_current_folder", dialog, "/work")
        call("dialog_set_default_response", dialog, -3)
        if call("dialog_run", dialog, result=I) == -3:
            path = call("file_chooser_get_filename", dialog, result=S).decode()
            Path(path).write_text(str(call("spin_button_get_value_as_int", count, result=I)))
        call("widget_destroy", dialog)
    button(box, "Write", choose)
elif job == "volume":
    def sound():
        dlg, content = window("Sound settings")
        slider = add(content, new("scale_new_with_range", 0, D(0), D(100), D(1)))
        call("widget_set_size_request", slider, 270, 50)
        button(content, "OK", lambda: save("volume", int(call("range_get_value", slider, result=D))))
        call("widget_show_all", dlg)
    button(box, "Sound", sound)
elif job == "booking":
    cal = add(box, new("calendar_new"))
    call("calendar_select_month", cal, 2, 2027)
    call("calendar_select_day", cal, 16)

    def book():
        y, m, d = I(), I(), I()
        call("calendar_get_date", cal, c.pointer(y), c.pointer(m), c.pointer(d))
        save("date", f"{y.value}-{m.value + 1:02}-{d.value:02}")
    button(box, "Book", book)
elif job == "orders":
    scroller = add(box, new("scrolled_window_new", P(), P()))
    call("widget_set_size_request", scroller, 300, 220)
    rows = add(scroller, new("box_new", 1, 0))
    for number in range(1, 251):
        row = add(rows, new("box_new", 0, 15))
        add(row, new("label_new", f"Order {number}"))
        button(row, "Ship", lambda n=number: save("shipped", n))
elif job == "install":
    add(box, new("label_new", "Installing"))

    def question(*_):
        dlg, content = window("Data")
        for name in ("Keep", "Discard"):
            button(content, name, lambda n=name: (save("answer", n.lower()), call("widget_destroy", dlg)))
        call("widget_show_all", dlg)
        return 0
    cb = c.CFUNCTYPE(I, P)(question)
    gtk.g_timeout_add(20000, cb, P())
elif job == "panel":
    area = add(box, new("drawing_area_new"))
    call("widget_set_size_request", area, 300, 120)
    call("widget_add_events", area, 256)
    cairo = c.CDLL("libcairo.so.2")

    def draw(_, ctx):
        for x, text in [(20, b"fan"), (120, b"pump"), (220, b"light")]:
            cairo.cairo_move_to(P(ctx), D(x), D(60))
            cairo.cairo_show_text(P(ctx), S(text))
        return 0

    def click(_, event):
        x, y = D(), D()
        gtk.gdk_event_get_coords(P(event), c.byref(x), c.byref(y))
        save("switches", ["fan", "pump", "light"][int(x.value // 100)])
        return 1
    bind(area, "draw", draw)
    bind(area, "button-press-event", click)
elif job == "vault":
    add(box, new("label_new", "Vault"))
    code = add(box, new("entry_new"))
    call("entry_set_visibility", code, 0)
    button(box, "Save", lambda: save("vault", call("entry_get_text", code, result=S).decode()))
elif job == "cells":
    store = new("list_store_new", 2, 20, 64)  # G_TYPE_BOOLEAN and G_TYPE_STRING
    for name in ("Light", "Dark"):
        it = c.create_string_buffer(128)
        call("list_store_append", store, it)
        call("list_store_set", store, it, 0, int(name == "Light"), 1, name, -1)
    tree = add(box, new("tree_view_new_with_model", store))
    tick = new("cell_renderer_toggle_new")

    def toggle(_, path):
        it = c.create_string_buffer(128)
        call("tree_model_get_iter_from_string", store, it, P(path))
        call("list_store_set", store, it, 0, 1, -1)
        save("row", c.string_at(path).decode())
        return 0

    bind(tick, "toggled", toggle)
    call("tree_view_insert_column_with_attributes", tree, -1, "Pick", tick, "active", 0, P())
    call("tree_view_insert_column_with_attributes", tree, -1, "Theme", new("cell_renderer_text_new"), "text", 1, P())
elif job == "export":
    def export():
        save("crashed", "yes")
        print("E-4471: report writer crashed", file=sys.stderr, flush=True)
        print("<data>:2:1: The style property GtkWidget:focus-padding is deprecated", file=sys.stderr, flush=True)
        call("main_quit")
    button(box, "Export", export)
else:
    raise ValueError(job)

call("widget_show_all", win)
call("main")
if job == "export":
    sys.exit(1)
