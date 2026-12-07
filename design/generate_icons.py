"""Generates src/GitWorktreeClient.Desktop/Theme/Icons.axaml from Lucide icons (ISC license).

Run from the repository root:  python design/generate_icons.py
Downloads the pinned lucide-static release into design/.icon-cache (git-ignored) on first use.
Each icon becomes one StreamGeometry on Lucide's 24-unit grid, meant to be stroked
(round caps and joins, 2 units wide at 24, which is 1.33 px at 16 px).
"""
import json, pathlib, re, urllib.request
import xml.etree.ElementTree as ET

VERSION = "1.88.0"
root = pathlib.Path(__file__).resolve().parent.parent
cache = root / "design" / ".icon-cache" / VERSION
cache.mkdir(parents=True, exist_ok=True)

# App name -> Lucide name. Keep the app names semantic so the set can be swapped.
ICONS = {
    "Repository": "folder-git-2",
    "Worktree": "folder-tree",
    "Branch": "git-branch",
    "Merge": "git-merge",
    "Commit": "git-commit-horizontal",
    "Compare": "git-compare",
    "Fetch": "refresh-cw",
    "Pull": "arrow-down-to-line",
    "Push": "arrow-up-from-line",
    "Publish": "cloud-upload",
    "ArrowUp": "arrow-up",
    "ArrowDown": "arrow-down",
    "ArrowRight": "arrow-right",
    "ChevronDown": "chevron-down",
    "ChevronUp": "chevron-up",
    "ChevronRight": "chevron-right",
    "ChevronLeft": "chevron-left",
    "Settings": "settings",
    "Refresh": "rotate-cw",
    "Plus": "plus",
    "Minus": "minus",
    "Delete": "trash-2",
    "Lock": "lock",
    "Unlock": "lock-open",
    "Move": "folder-input",
    "Search": "search",
    "Close": "x",
    "Check": "check",
    "Copy": "copy",
    "More": "ellipsis",
    "Undo": "undo-2",
    "Squash": "fold-vertical",
    "FullContext": "unfold-vertical",
    "Expand": "maximize-2",
    "Collapse": "minimize-2",
    "Whitespace": "pilcrow",
    "LayoutUnified": "square",
    "LayoutSplit": "columns-2",
    "LayoutStacked": "rows-2",
    "OpenExternal": "external-link",
    "History": "history",
    "Filter": "list-filter",
    "User": "circle-user",
    "Edit": "pencil",
    "Info": "info",
    "Warning": "triangle-alert",
    "Error": "circle-alert",
    "Success": "circle-check",
    "Folder": "folder",
    "FolderOpen": "folder-open",
    "Terminal": "square-terminal",
    "File": "file",
    "Key": "key-round",
    "Globe": "globe",
    "SelectAll": "list-checks",
    "Sun": "sun",
    "Moon": "moon",
    "Monitor": "monitor",
    "Clone": "cloud-download",
    "Stage": "plus",
    "Unstage": "minus",
    "Changes": "file-diff",
    "Link": "link",
    "Pin": "pin",
    "Archive": "archive",
}

def fetch(name: str) -> str:
    path = cache / f"{name}.svg"
    if not path.exists():
        url = f"https://unpkg.com/lucide-static@{VERSION}/icons/{name}.svg"
        with urllib.request.urlopen(url, timeout=30) as response:
            path.write_bytes(response.read())
    return path.read_text(encoding="utf-8")

def n(value: float) -> str:
    text = f"{value:.3f}".rstrip("0").rstrip(".")
    return text if text not in ("-0", "") else "0"

def circle(cx, cy, r):
    return f"M{n(cx - r)},{n(cy)} A{n(r)},{n(r)} 0 1 0 {n(cx + r)},{n(cy)} A{n(r)},{n(r)} 0 1 0 {n(cx - r)},{n(cy)} Z"

def rect(x, y, w, h, rx, ry):
    if rx <= 0 and ry <= 0:
        return f"M{n(x)},{n(y)} H{n(x + w)} V{n(y + h)} H{n(x)} Z"
    rx = min(rx or ry, w / 2); ry = min(ry or rx, h / 2)
    return (f"M{n(x + rx)},{n(y)} H{n(x + w - rx)} A{n(rx)},{n(ry)} 0 0 1 {n(x + w)},{n(y + ry)} "
            f"V{n(y + h - ry)} A{n(rx)},{n(ry)} 0 0 1 {n(x + w - rx)},{n(y + h)} "
            f"H{n(x + rx)} A{n(rx)},{n(ry)} 0 0 1 {n(x)},{n(y + h - ry)} "
            f"V{n(y + ry)} A{n(rx)},{n(ry)} 0 0 1 {n(x + rx)},{n(y)} Z")

def points(text, close):
    values = [float(v) for v in re.split(r"[\s,]+", text.strip()) if v]
    pairs = list(zip(values[0::2], values[1::2]))
    data = "M" + " L".join(f"{n(px)},{n(py)}" for px, py in pairs)
    return data + (" Z" if close else "")

ARITY = {"m": 2, "l": 2, "h": 1, "v": 1, "c": 6, "s": 4, "q": 4, "t": 2, "a": 7, "z": 0}
NUMBER = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")

def normalize(d: str) -> str:
    """Re-emits SVG path data with explicit commands and separators.

    SVG allows compact forms (implicit repeats, "0 01" arc flags, "-3-3") that not every
    parser accepts, and a relative "m" at the start of a path element is absolute, which
    stops being true once several path elements are joined into one geometry.
    """
    out, i, first = [], 0, True
    command = None
    while i < len(d):
        ch = d[i]
        if ch.isspace() or ch == ",":
            i += 1
            continue
        if ch.isalpha():
            command = ch
            i += 1
            if command.lower() == "z":
                out.append("Z")
                continue
        elif command is None:
            raise ValueError("path data must start with a command")
        key = command.lower()
        values = []
        for index in range(ARITY[key]):
            while i < len(d) and (d[i].isspace() or d[i] == ","):
                i += 1
            if key == "a" and index in (3, 4):
                values.append(d[i]); i += 1
                continue
            match = NUMBER.match(d, i)
            if not match:
                raise ValueError(f"bad number at {i} in {d!r}")
            values.append(n(float(match.group())))
            i = match.end()
        emit = command
        if first and command == "m":
            emit = "M"
        first = False
        out.append(emit + " ".join(values))
        if key == "m":
            command = "l" if command == "m" else "L"
    return " ".join(out)

def convert(svg: str) -> str:
    tree = ET.fromstring(svg)
    parts = []
    for element in tree.iter():
        tag = element.tag.split("}")[-1]
        a = element.attrib
        f = lambda key, default=0.0: float(a.get(key, default))
        if tag == "path":
            parts.append(normalize(a["d"]))
        elif tag == "circle":
            parts.append(circle(f("cx"), f("cy"), f("r")))
        elif tag == "ellipse":
            raise ValueError("ellipse is not supported")
        elif tag == "line":
            parts.append(f"M{n(f('x1'))},{n(f('y1'))} L{n(f('x2'))},{n(f('y2'))}")
        elif tag == "rect":
            parts.append(rect(f("x"), f("y"), f("width"), f("height"), f("rx"), f("ry")))
        elif tag == "polyline":
            parts.append(points(a["points"], False))
        elif tag == "polygon":
            parts.append(points(a["points"], True))
        elif tag not in ("svg", "g"):
            raise ValueError(f"unsupported element {tag}")
    return " ".join(parts)

out = [f"<!-- Generated by design/generate_icons.py from Lucide {VERSION} (ISC, see design/LUCIDE-LICENSE.txt). Do not edit by hand. -->",
       '<ResourceDictionary xmlns="https://github.com/avaloniaui"',
       '                    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml">']
for app_name, lucide_name in ICONS.items():
    data = convert(fetch(lucide_name))
    out.append(f'  <StreamGeometry x:Key="Icon{app_name}">{data}</StreamGeometry>')
out += ["</ResourceDictionary>", ""]
target = root / "src" / "GitWorktreeClient.Desktop" / "Theme" / "Icons.axaml"
target.write_text("\n".join(out), encoding="utf-8")
(root / "design" / "icons.json").write_text(json.dumps({"lucide": VERSION, "icons": ICONS}, indent=2) + "\n", encoding="utf-8")
print(f"wrote {target} ({len(ICONS)} icons, Lucide {VERSION})")
