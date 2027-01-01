"""Writes the licenses of the libraries in the program to plugin/licenses. Run it after changing one."""
import json, pathlib, subprocess
here = pathlib.Path(__file__).resolve().parent
meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"], cwd=here, capture_output=True, check=True).stdout)
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
seen, waiting = set(), [meta["resolve"]["root"]]
while waiting:
    i = waiting.pop()
    if i not in seen:
        seen.add(i)
        waiting += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
packages = sorted((p for p in meta["packages"] if p["id"] in seen and p["source"]), key=lambda p: (p["name"], p["version"]))
folders = {p["id"]: pathlib.Path(p["manifest_path"]).parent for p in packages}
texts, out, bare = {}, [f"{len(packages)} packages", ""], []
for p in packages:
    name = f"{p['name']} {p['version']}"
    out += [f"{name}  ({p['license'] or 'see its license text'})"] + ([f"    {p['repository']}"] if p["repository"] else [])
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.rglob("*")) if f.is_file() and len(f.relative_to(folder).parts) < 4 and f.suffix.lower() in ("", ".txt", ".md", ".mit", ".apache")
             and any(k in f.name.lower() for k in ("license", "licence", "copying", "copyright", "notice"))]
    if not files:
        # Some leave it out of their package. Another of the same repository has it,
        # or else it is the text of the Apache license, which is always the same.
        same = [folders[q["id"]] for q in packages if q["repository"] == p["repository"] and q["license"] == p["license"]]
        files = [f for d in same for f in sorted(d.glob("LICENSE*"))][:1]
        if not files and "Apache-2.0" in p["license"]:
            files = [here / "plugin/LICENSE.txt"]
    if not files: bare.append(name)
    for f in files:
        t = f.read_text(encoding="utf-8", errors="replace").replace("\r", "").strip("\n")
        texts.setdefault(" ".join(t.split()), (t, []))[1].append(name)
for t, users in sorted(texts.values(), key=lambda x: x[1]):
    out += ["", "-" * 92, "Used by " + ", ".join(dict.fromkeys(users)), "", t]
(here / "plugin/licenses/libraries.txt").write_text("\n".join(out) + "\n", encoding="utf-8")
print(len(packages), "packages, without a text of their own:", bare)
print(sorted({p["license"] or "?" for p in packages}))
