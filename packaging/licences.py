"""Writes the licences of the libraries that end up in the programs.

python packaging/licences.py OUT.txt [TARGET...]      without a target: all those published
"""
import collections
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGETS = [
    "aarch64-pc-windows-msvc", "x86_64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
]
LICENCE_FILE = re.compile(r"^(licen[cs]e|copying|notice|unlicense|copyright|ofl|ufl)", re.I)


def licences(out, targets):
    packages = {}
    for target in targets:
        cmd = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]
        meta = json.loads(subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, encoding="utf-8").stdout)
        known = {p["id"]: p for p in meta["packages"]}
        # Only what ends up in the programs: no build or test dependency.
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        todo, seen = [meta["resolve"]["root"]], set()
        while todo:
            i = todo.pop()
            if i in seen:
                continue
            seen.add(i)
            todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
        for i in seen - {meta["resolve"]["root"]}:
            packages[(known[i]["name"], known[i]["version"])] = known[i]
    texts, bare = collections.OrderedDict(), []
    for (name, version), p in sorted(packages.items()):
        folder = pathlib.Path(p["manifest_path"]).parent
        files = [f for f in folder.rglob("*") if f.is_file() and LICENCE_FILE.match(f.name) and len(f.relative_to(folder).parts) <= 3
                 and f.suffix.lower() not in {".rs", ".ttf", ".otf", ".html"}]
        if not files:
            bare.append(f"{name} {version}")
        for f in sorted(files):
            text = f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            texts.setdefault(text, []).append(f"{name} {version}")
    lines = [
        "Bibliothèques utilisées par Chambre noire, avec leur licence",
        "=" * 60, "",
        "Code source de Chambre noire, de quoi reconstruire les programmes avec une version",
        "modifiée de ces bibliothèques : https://github.com/guillaumesp/chambre-noire",
        "Code source de chaque bibliothèque : https://crates.io/crates/NOM", "",
    ]
    lines += [f"- {n} {v} : {p['license'] or 'voir son texte'}" + (f" ({p['repository']})" if p["repository"] else "") for (n, v), p in sorted(packages.items())]
    lines += ["", "SQLite (domaine public) est inclus par libsqlite3-sys. La bibliothèque standard de Rust est sous licence MIT ou Apache-2.0.", ""]
    if bare:
        lines += ["Sans texte joint à leur code, sous la licence nommée ci-dessus : " + ", ".join(bare) + ".", ""]
    for text, users in texts.items():
        lines += ["=" * 80, "Texte joint par : " + ", ".join(dict.fromkeys(users)), "=" * 80, text, ""]
    pathlib.Path(out).write_text("\n".join(lines), encoding="utf-8", newline="\n")
    print(f"{len(packages)} libraries, {len(texts)} texts, {len(bare)} without a text")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    licences(sys.argv[1], sys.argv[2:] or TARGETS)
