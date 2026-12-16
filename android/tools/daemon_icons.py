#!/usr/bin/env python3
"""Convert the Daemon icon set (SVG) into Android vector drawables.

    python3 tools/daemon_icons.py            # write res/drawable/ic_daemon_*.xml
    python3 tools/daemon_icons.py --check    # fail if a drawable is missing/stale

Source: ~/.local/share/icons/Daemon-Icons/scalable (GPL-3.0, see NOTICE).
The generated drawables are single-colour: every fill/stroke becomes
#FFFFFFFF and the app tints them at runtime (teal #66FFE8, red #FF0062 for
destructive actions; see logic/IconTable.kt).

Only the SVG features this icon set actually uses are supported, on purpose:
plain `<path>` elements (with optional nesting in `<g>`), `style`/`fill`/
`stroke`/`stroke-width`/`fill-rule`, and `scale()`/`translate()`/`matrix(a,b,c,d,e,f)`
transforms.  Anything else is a hard error, never a silent half-icon.
"""
import argparse
import os
import re
import sys
import xml.etree.ElementTree as ET

HERE = os.path.dirname(os.path.abspath(__file__))
ANDROID = os.path.dirname(HERE)
APP = os.path.join(ANDROID, "app")
OUT_DIR = os.path.join(APP, "src", "main", "res", "drawable")
ICON_ROOT = os.path.expanduser("~/.local/share/icons/Daemon-Icons/scalable")

# key -> source SVG (relative to ICON_ROOT)
SOURCES = {
    "folder": "places/folder.svg",
    "folder_download": "places/folder-downloads.svg",
    "folder_music": "places/folder-music.svg",
    "folder_pictures": "places/folder-pictures.svg",
    "folder_videos": "places/folder-videos.svg",
    "folder_documents": "places/folder-documents.svg",
    "home": "places/user-home.svg",
    "root": "places/folder-root.svg",
    "network": "places/network-server.svg",
    "storage_phone": "devices/drive-harddisk.svg",
    "storage_sd": "devices/media-flash-sd-mmc.svg",
    "storage_usb": "devices/media-flash.svg",
    "file_text": "mimes/text-x-generic.svg",
    "file_image": "mimes/image-x-generic.svg",
    "file_video": "mimes/video-x-generic.svg",
    "file_audio": "mimes/audio-x-generic.svg",
    "file_pdf": "mimes/application-pdf.svg",
    "file_archive": "mimes/package-x-generic.svg",
    "file_exec": "mimes/application-x-executable.svg",
    "file_html": "mimes/text-html.svg",
    "file_generic": "mimes/application-octet-stream.svg",
    "up": "actions/go-up.svg",
    "sort": "actions/view-sort-ascending.svg",
    "refresh": "actions/view-refresh.svg",
    "new_folder": "actions/folder-new.svg",
    "new_file": "actions/document-new.svg",
    "copy": "actions/edit-copy.svg",
    "cut": "actions/edit-cut.svg",
    "paste": "actions/edit-paste.svg",
    "delete": "actions/edit-delete.svg",
    "rename": "actions/edit-rename.svg",
    "search": "actions/edit-find.svg",
    "properties": "actions/document-properties.svg",
    "select_all": "actions/edit-select-all.svg",
    "hidden": "actions/view-hidden.svg",
    "pane": "actions/dialog-rows-and-columns.svg",
    "settings": "actions/settings.svg",
    "cancel": "actions/dialog-cancel.svg",
    "pause": "actions/media-playback-pause.svg",
    "resume": "actions/media-playback-start.svg",
    "replace": "actions/edit-find-replace.svg",
    "share": "actions/document-share.svg",
    "bookmark": "actions/bookmarks.svg",
    "recent": "actions/document-open-recent.svg",
    "grid": "actions/view-grid.svg",
    "list": "actions/view-list-tree.svg",
}

WHITE = "#FFFFFFFF"
CLEAR = "#00000000"


class ConvertError(Exception):
    pass


def local(tag):
    return tag.split("}")[-1]


def parse_style(text):
    out = {}
    if not text:
        return out
    for part in text.split(";"):
        if ":" in part:
            k, v = part.split(":", 1)
            out[k.strip().lower()] = v.strip()
    return out


def inherited(elem, inherited_attrs):
    a = dict(inherited_attrs)
    style = parse_style(elem.get("style"))
    for k in ("fill", "stroke", "stroke-width", "fill-rule"):
        if k in style:
            a[k] = style[k]
        elif elem.get(k) is not None:
            a[k] = elem.get(k)
    return a


def transform_group(t):
    """Return (attrs dict, remaining transform) for a supported transform."""
    t = (t or "").strip()
    if not t:
        return {}, None
    m = re.fullmatch(r"scale\(\s*([-\d.]+)(?:\s*,\s*([-\d.]+))?\s*\)", t)
    if m:
        sx = float(m.group(1))
        sy = float(m.group(2)) if m.group(2) is not None else sx
        return {"android:scaleX": fmt(sx), "android:scaleY": fmt(sy)}, None
    m = re.fullmatch(r"translate\(\s*([-\d.]+)(?:(?:\s*,\s*|\s+)([-\d.]+))?\s*\)", t)
    if m:
        tx = float(m.group(1))
        ty = float(m.group(2)) if m.group(2) is not None else 0.0
        return {"android:translateX": fmt(tx), "android:translateY": fmt(ty)}, None
    m = re.fullmatch(
        r"matrix\(\s*([-\d.]+)[\s,]+([-\d.]+)[\s,]+([-\d.]+)[\s,]+([-\d.]+)[\s,]+([-\d.]+)[\s,]+([-\d.]+)\s*\)",
        t,
    )
    if m:
        a, b, c, d, e, f = (float(x) for x in m.groups())
        # VectorDrawable groups are: scale/rotate/translate, no shear.  The set
        # only uses axis-aligned matrices; verify that before emitting one.
        if abs(b) > 1e-9 or abs(c) > 1e-9:
            raise ConvertError(f"shear matrix is not supported: {t}")
        return {
            "android:scaleX": fmt(a),
            "android:scaleY": fmt(d),
            "android:translateX": fmt(e),
            "android:translateY": fmt(f),
        }, None
    raise ConvertError(f"unsupported transform: {t}")


def fmt(v):
    s = f"{v:.6f}".rstrip("0").rstrip(".")
    return s if s else "0"


def collect(elem, attrs, out_paths):
    attrs = inherited(elem, attrs)
    group_attrs = {}
    if local(elem.tag) == "g":
        g, _ = transform_group(elem.get("transform"))
        group_attrs = g
    for child in elem:
        tag = local(child.tag)
        if tag in ("defs", "metadata", "style", "title", "desc", "namedview", "RDF", "Work", "format"):
            continue
        if tag == "g":
            collect(child, attrs, out_paths)
        elif tag == "path":
            out_paths.append(path_entry(child, attrs))
        else:
            raise ConvertError(f"unsupported SVG element <{tag}>")
    return group_attrs


def path_entry(elem, attrs):
    d = elem.get("d")
    if not d:
        raise ConvertError("path without d")
    a = inherited(elem, attrs)
    fill = (a.get("fill") or "").strip().lower()
    stroke = (a.get("stroke") or "").strip().lower()
    fill_none = fill in ("none", "transparent")
    stroke_none = stroke in ("", "none", "transparent")
    if fill_none and stroke_none:
        raise ConvertError("path with neither fill nor stroke")
    entry = {
        "d": d,
        "fillColor": CLEAR if fill_none else WHITE,
        "strokeColor": CLEAR if stroke_none else WHITE,
        "strokeWidth": a.get("stroke-width", "1") if not stroke_none else None,
        "evenOdd": (a.get("fill-rule", "").strip().lower() == "evenodd"),
    }
    g, _ = transform_group(elem.get("transform"))
    return entry, g


def convert(key, src):
    tree = ET.parse(src)
    root = tree.getroot()
    vb = root.get("viewBox")
    if vb:
        vx, vy, vw, vh = (float(x) for x in re.split(r"[\s,]+", vb.strip()))
    else:
        w = float(root.get("width", "48"))
        h = float(root.get("height", "48"))
        vx, vy, vw, vh = 0.0, 0.0, w, h
    if abs(vx) > 1e-9 or abs(vy) > 1e-9:
        raise ConvertError("a translated viewBox is not supported")

    top_group = {}
    paths = []
    for child in root:
        tag = local(child.tag)
        if tag in ("defs", "metadata", "style", "title", "desc", "namedview", "sodipodi:namedview"):
            continue
        if tag == "path":
            paths.append(path_entry(child, {}))
        elif tag == "g":
            g = collect(child, {}, paths)
            if g:
                top_group = g
        else:
            raise ConvertError(f"unsupported top-level <{tag}>")

    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        "<!-- Generated by tools/daemon_icons.py from the Daemon icon set",
        f"     ({src}); GPL-3.0, see NOTICE. Do not edit by hand. -->",
        '<vector xmlns:android="http://schemas.android.com/apk/res/android"',
        '    android:width="24dp"',
        '    android:height="24dp"',
        f'    android:viewportWidth="{fmt(vw)}"',
        f'    android:viewportHeight="{fmt(vh)}">',
    ]
    indent = "    "
    if top_group:
        attrs = " ".join(f'{k}="{v}"' for k, v in top_group.items())
        lines.append(f"    <group {attrs}>")
        indent = "        "
    for entry, g in paths:
        inner = indent + "    "
        if g:
            attrs = " ".join(f'{k}="{v}"' for k, v in g.items())
            lines.append(f"{indent}<group {attrs}>")
            indent = inner
        parts = [f'{indent}<path', f'{inner}android:pathData="{entry["d"]}"']
        parts.append(f'{inner}android:fillColor="{entry["fillColor"]}"')
        if entry["evenOdd"]:
            parts.append(f'{inner}android:fillType="evenOdd"')
        parts.append(f'{inner}android:strokeColor="{entry["strokeColor"]}"')
        if entry["strokeWidth"]:
            parts.append(f'{inner}android:strokeWidth="{entry["strokeWidth"]}"')
            parts.append(f'{inner}android:strokeLineCap="round"')
            parts.append(f'{inner}android:strokeLineJoin="round"')
        parts[-1] += " />"
        lines.extend(parts)
        if g:
            lines.append(f"{indent}</group>")
    if top_group:
        lines.append("    </group>")
    lines.append("</vector>")
    lines.append("")
    return "\n".join(lines)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true", help="verify generated files, write nothing")
    ap.add_argument("--icon-root", default=ICON_ROOT)
    args = ap.parse_args()

    missing = []
    changed = []
    for key, rel in sorted(SOURCES.items()):
        src = os.path.join(args.icon_root, rel)
        out = os.path.join(OUT_DIR, f"ic_daemon_{key}.xml")
        name = os.path.basename(out)
        if not os.path.exists(src):
            missing.append(rel)
            continue
        try:
            text = convert(key, src)
        except ConvertError as e:
            print(f"ERROR {rel}: {e}", file=sys.stderr)
            return 2
        if args.check:
            if not os.path.exists(out):
                changed.append(f"missing {name}")
            else:
                with open(out, encoding="utf-8") as f:
                    if f.read() != text:
                        changed.append(f"stale {name}")
            continue
        os.makedirs(OUT_DIR, exist_ok=True)
        with open(out, "w", encoding="utf-8") as f:
            f.write(text)
    if missing:
        print("missing sources: " + ", ".join(missing), file=sys.stderr)
        return 2
    if args.check and changed:
        print("out of date:\n  " + "\n  ".join(changed), file=sys.stderr)
        return 1
    print(f"ok: {len(SOURCES)} icons" + (" (checked)" if args.check else " written"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
