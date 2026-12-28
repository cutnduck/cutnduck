#!/usr/bin/env python3
"""Writes ui/licenses.txt: the licenses of the libraries built into the Cut'n'Duck app.

The list covers what ends up in the program (normal dependencies of the app, not build
tools or macros), for the Windows build unless another target is named. Each library's own license files are copied from
its package; identical texts are printed once, with every library that uses them.

Run it after changing dependencies (the Windows workflow runs it before every build):

    python3 tools/licenses.py [x86_64-unknown-linux-gnu]

The list in the repository is the one for Windows; the Linux workflow makes its own.
"""

import hashlib
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "ui" / "licenses.txt"
APP = "cutnduck"
TARGET = sys.argv[1] if len(sys.argv) > 1 else "x86_64-pc-windows-msvc"
NAMES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


def metadata():
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET],
        # cargo writes UTF-8; without this, Windows decodes it as cp1252 and fails
        cwd=ROOT, check=True, capture_output=True, encoding="utf-8",
    ).stdout
    return json.loads(out)


def shipped(meta):
    """Packages built into the app: followed through normal dependencies only."""
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = next(p["id"] for p in meta["packages"] if p["name"] == APP)
    seen, todo = set(), [root]
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                todo.append(d["pkg"])
    out = []
    for i in seen:
        p = pkgs[i]
        if p["name"].startswith("cutnduck"):
            continue
        if all("proc-macro" in t["kind"] for t in p["targets"] if "lib" in t["kind"] or "proc-macro" in t["kind"]) \
                and any("proc-macro" in t["kind"] for t in p["targets"]):
            continue  # runs at build time only, not part of the program
        out.append(p)
    return sorted(out, key=lambda p: (p["name"].lower(), p["version"]))


def license_files(p):
    d = pathlib.Path(p["manifest_path"]).parent
    files = []
    if p.get("license_file"):
        files.append(d / p["license_file"])
    for f in sorted(d.iterdir()):
        if f.is_file() and f.name.lower().startswith(NAMES) and f not in files:
            files.append(f)
    return [f for f in files if f.is_file()]


LAME = """\
LAME (biblioteka kodowania MP3, pakiety mp3lame-encoder i mp3lame-sys)
-----------------------------------------------------------------------
Cut'n'Duck zawiera bibliotekę LAME, udostępnianą na licencji GNU LGPL (jej tekst jest niżej,
przy pakietach mp3lame-sys i mp3lame-encoder). Kod źródłowy LAME w wersji użytej
w programie jest w pakiecie mp3lame-sys {ver} (https://crates.io/crates/mp3lame-sys/{ver},
katalog "lame"), a także na https://lame.sourceforge.io. Kto otrzymał program, ma prawo
zbudować go ponownie ze zmienioną wersją LAME: na żądanie otrzyma kod źródłowy programu
albo pliki potrzebne do jego ponownego zbudowania.

Cut'n'Duck includes the LAME library, licensed under the GNU LGPL (its text is below, with the
mp3lame-sys and mp3lame-encoder packages). The source of the LAME version used is in the
mp3lame-sys {ver} package (link above, folder "lame") and at https://lame.sourceforge.io.
Anyone who received the program may rebuild it with a modified LAME: on request they get
the program's source, or the files needed to rebuild it.
"""

WEBVIEW = """\
Microsoft Edge WebView2
-----------------------
Instalator zawiera instalator środowiska Microsoft Edge WebView2 Runtime, rozpowszechniany
na warunkach licencji Microsoft (https://developer.microsoft.com/microsoft-edge/webview2/).
The installer includes the Microsoft Edge WebView2 Runtime installer, distributed under
Microsoft's terms (link above).
"""


WHISPER = """\
whisper.cpp i ggml (rozpoznawanie mowy, w pakiecie whisper-rs-sys {ver})
-----------------------------------------------------------------------
Transkrypcja korzysta z biblioteki whisper.cpp (licencja MIT, tekst niżej). Modele
rozpoznawania mowy nie są częścią programu: pobiera się je przy pierwszej transkrypcji
(Whisper, OpenAI, licencja MIT; detektor mowy Silero VAD, licencja MIT).
Transcription uses whisper.cpp (MIT license, text below). The speech models are not part of
the program: they are downloaded at the first transcription (Whisper by OpenAI, MIT;
Silero VAD, MIT).

{text}
"""


def main():
    meta = metadata()
    pkgs = shipped(meta)
    by_text = {}  # hash -> (text, [packages])
    missing = []
    for p in pkgs:
        files = license_files(p)
        if not files:
            missing.append(p)
            continue
        for f in files:
            text = f.read_text(encoding="utf-8", errors="replace").strip().replace("\r\n", "\n")
            # the same license laid out differently (line breaks, spacing) is printed once
            h = hashlib.sha256(" ".join(text.split()).lower().encode()).hexdigest()
            by_text.setdefault(h, (text, []))[1].append(p)
    lame = next((p for p in pkgs if p["name"] == "mp3lame-sys"), None)

    out = []
    out.append("Cut'n'Duck — licencje bibliotek zewnętrznych / third-party licenses\n")
    out.append("=" * 66 + "\n\n")
    out.append(
        "Cut'n'Duck korzysta z bibliotek open source wymienionych niżej. Każda jest udostępniana\n"
        "na własnej licencji; poniżej są ich teksty i informacje o autorach.\n"
        "Cut'n'Duck uses the open-source libraries listed below, each under its own license;\n"
        "their texts and copyright notices follow.\n\n"
    )
    if lame:
        out.append(LAME.format(ver=lame["version"]) + "\n")
    if "windows" in TARGET:
        out.append(WEBVIEW + "\n")
    wsys = next((p for p in pkgs if p["name"] == "whisper-rs-sys"), None)
    if wsys:
        lic = pathlib.Path(wsys["manifest_path"]).parent / "whisper.cpp" / "LICENSE"
        out.append(WHISPER.format(ver=wsys["version"], text=lic.read_text(encoding="utf-8").strip()) + "\n")
    out.append(f"Biblioteki / libraries ({len(pkgs)})\n" + "-" * 24 + "\n")
    for p in pkgs:
        out.append(f"{p['name']} {p['version']} — {p.get('license') or '?'}"
                   + (f" — {p['repository']}" if p.get("repository") else "") + "\n")
    out.append("\n")
    groups = sorted(by_text.values(), key=lambda g: g[1][0]["name"].lower())
    for text, users in groups:
        names = ", ".join(sorted({f"{u['name']} {u['version']}" for u in users}))
        out.append("=" * 66 + "\n")
        out.append(f"Dotyczy / applies to: {names}\n")
        out.append("=" * 66 + "\n\n" + text + "\n\n")
    if missing:
        out.append("=" * 66 + "\n")
        out.append("Pakiety bez pliku licencji (licencja według opisu pakietu) / packages without a\n"
                   "license file (license as declared by the package):\n")
        for p in missing:
            out.append(f"  {p['name']} {p['version']} — {p.get('license') or '?'}\n")
        out.append("Pełne teksty tych licencji są wyżej, przy innych bibliotekach na tej samej licencji.\n"
                   "The full texts of these licenses are above, with other libraries under the same license.\n")
    OUT.write_text("".join(out), encoding="utf-8", newline="\n")
    print(f"{OUT.relative_to(ROOT)}: {len(pkgs)} libraries, {len(by_text)} license texts, "
          f"{len(missing)} without a file", file=sys.stderr)


if __name__ == "__main__":
    main()
