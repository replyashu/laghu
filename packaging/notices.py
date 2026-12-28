#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES from the license files of everything the macOS app contains. Run it after changing dependencies.
Needs the crates in Cargo's registry, so build once before."""
import html, json, os, re, subprocess, sys, zipfile

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
target = "aarch64-apple-darwin"
run = lambda *a: subprocess.run(a, cwd=root, check=True, capture_output=True, text=True).stdout
# Licenses that ask for nothing but a notice. Anything else stops the script.
FINE = {"MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "0BSD", "Unlicense", "Unicode-3.0", "OFL-1.1", "Ubuntu-font-1.0", "BSL-1.0", "CC0-1.0"}
MIT = """MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""

def fine(expr):
    """An SPDX expression can be met with licenses from the list."""
    e = expr.replace("/", " OR ")
    words = re.findall(r"\(|\)|[^\s()]+", e)
    py = " ".join({"OR": "or", "AND": "and", "(": "(", ")": ")"}.get(w, str(w in FINE)) for w in words)
    return eval(py)  # Only True, False, and, or and brackets.

packages = {(p["name"], p["version"]): p for p in json.loads(run("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target))["packages"]}
used = sorted({tuple(l.split()[:2]) for l in run("cargo", "tree", "--locked", "-e", "normal", "--target", target, "--prefix", "none").splitlines() if l.strip()})
apache = open(os.path.join(root, "LICENSE")).read().strip()
texts, rows, own = {}, [], []
def add(text, who):
    # Copies that differ only in spacing count as one text.
    texts.setdefault(" ".join(text.split()), ("\n".join(l.rstrip() for l in text.strip().splitlines()), []))[1].append(who)
for name, version in used:
    p = packages[(name, version[1:])]
    if name == "ferrostudio": continue
    lic, who = p["license"] or "", f"{name} {version[1:]}"
    if not lic or not fine(lic): sys.exit(f"{who} has the license {lic or 'unknown'}, which needs a look.")
    rows.append(f"{who}  |  {lic}  |  {p['repository'] or ''}")
    folder = os.path.dirname(p["manifest_path"])
    files = sorted(f for f in os.listdir(folder) if re.search(r"LICEN[SC]E|COPYING|NOTICE|COPYRIGHT", f, re.I) and "GPL" not in f.upper() and os.path.isfile(os.path.join(folder, f)))
    for f in files: add(open(os.path.join(folder, f), encoding="utf-8", errors="replace").read(), who)
    if not files:
        own.append(who)
        if "Apache-2.0" in lic: add(apache, who)
        else:
            authors = ", ".join(re.sub(r"\s*<.*?>", "", a) for a in p["authors"]) or f"the {name} authors"
            add(f"Copyright (c) {authors}\n\n{MIT}", who)
    if name == "epaint_default_fonts":
        fonts = os.path.join(folder, "fonts")
        for f in sorted(os.listdir(fonts)):
            if f.endswith(".txt"): add(open(os.path.join(fonts, f), encoding="utf-8", errors="replace").read(), f"Font: {f[:-4]} (in {who})")
with zipfile.ZipFile(os.path.join(root, "assets/gradle-wrapper.jar")) as z: add(z.read("META-INF/LICENSE").decode(), "Gradle wrapper (gradlew, gradlew.bat, gradle-wrapper.jar)")
doc = os.path.join(run("rustc", "--print", "sysroot").strip(), "share/doc/rust")
page = open(os.path.join(doc, "COPYRIGHT-library.html"), encoding="utf-8").read()
# The page repeats each license in full. The texts are taken out one by one, so that every text appears once.
for t in re.findall(r"(?s)<pre>(.*?)</pre>", page): add(html.unescape(re.sub(r"<[^>]+>", "", t)), "Rust standard library")
page = re.sub(r"(?s)<(style|head)>.*?</\1>|<pre>.*?</pre>", "", page)
add(re.sub(r"\s*\n\s*", "\n", html.unescape(re.sub(r"<[^>]+>", "", page))), "Rust standard library")
for f in ("MIT.txt", "Apache-2.0.txt", "Unicode-3.0.txt"): add(open(os.path.join(doc, "licenses", f), encoding="utf-8").read(), "Rust standard library")

out = ["THIRD-PARTY NOTICES", "", "FerroStudio contains the software and fonts below. Each belongs to its authors and is used under its own license.",
       "Where a project offers a choice of licenses, any of them that asks only for a notice applies. No GPL terms are chosen.", "",
       "Fonts: Hack, Noto Emoji, Ubuntu Light, emoji-icon-font and egui-icons, from epaint_default_fonts.",
       "Gradle wrapper: Copyright the Gradle authors, Apache License 2.0, https://github.com/gradle/gradle",
       "Rust standard library: MIT OR Apache-2.0, https://github.com/rust-lang/rust", "", *rows, "",
       "These packages come without a license file. The text of the license they name is given for them:", ", ".join(own) + "."]
for t, who in sorted(texts.values(), key=lambda x: (-len(set(x[1])), x[1])): out += ["", "=" * 80, ", ".join(dict.fromkeys(who)), "-" * 80, "", t]
open(os.path.join(root, "THIRD_PARTY_NOTICES"), "w", encoding="utf-8").write("\n".join(out) + "\n")
print(f"{len(rows)} packages, {len(texts)} different texts, {len(own)} without a license file")
