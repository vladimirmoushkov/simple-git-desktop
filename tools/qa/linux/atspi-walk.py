#!/usr/bin/env python3
"""Walks the AT-SPI tree of every application on the session's accessibility bus and lists, for Simple Git
Desktop, every push button / toggle button / menu item without a name. Prints a summary and writes the full tree.
    python3 atspi-walk.py OUT.txt
"""
import sys
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

out = open(sys.argv[1], "w")
desktop = Atspi.get_desktop(0)
apps = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
print("applications on the bus:", [a.get_name() for a in apps if a])
# The application's name comes from App.axaml (Name="Simple Git Desktop").
target = [a for a in apps if a and "Simple Git Desktop" in (a.get_name() or "")]
if not target:
    print("RESULT no Simple Git Desktop application on the AT-SPI bus")
    sys.exit(2)
count = {"nodes": 0, "buttons": 0, "unnamed": 0}
unnamed = []


def walk(node, depth):
    if node is None or depth > 60:
        return
    count["nodes"] += 1
    role = node.get_role_name()
    name = node.get_name() or ""
    desc = node.get_description() or ""
    out.write("  " * depth + f"[{role}] {name!r} {desc!r}\n")
    if role in ("push button", "toggle button", "menu item", "check box", "radio button", "combo box"):
        count["buttons"] += 1
        if not name.strip():
            count["unnamed"] += 1
            try:
                ext = node.get_extents(Atspi.CoordType.WINDOW)
                where = f"at {ext.x},{ext.y} {ext.width}x{ext.height}"
            except Exception:
                where = ""
            parent = node.get_parent()
            unnamed.append(f"{role} {where} parent [{parent.get_role_name() if parent else '-'}] {parent.get_name() if parent else ''!r}")
    for i in range(node.get_child_count()):
        try:
            walk(node.get_child_at_index(i), depth + 1)
        except Exception as e:  # noqa: BLE001
            out.write("  " * (depth + 1) + f"<error {e}>\n")


for app in target:
    walk(app, 0)
print(f"RESULT nodes {count['nodes']}, buttons/menu items/toggles {count['buttons']}, without a name {count['unnamed']}")
for u in unnamed:
    print("  unnamed:", u)
