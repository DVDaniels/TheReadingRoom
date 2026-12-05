"""Turns src-tauri/tauri.conf.json into My Day by The Reading Room's, in a build job only (never committed):
the settings in tauri.myday.conf.json go on top (objects merged, lists replaced), and src/myday.html is made.
`tauri ios init` reads tauri.conf.json itself, so the Xcode project gets My Day's name and bundle id."""
import json, os, subprocess, sys
root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
base_p = os.path.join(root, "src-tauri/tauri.conf.json")
base, over = json.load(open(base_p)), json.load(open(os.path.join(root, "src-tauri/tauri.myday.conf.json")))
def merge(a, b):
    for k, v in b.items():
        a[k] = merge(a[k], v) if isinstance(v, dict) and isinstance(a.get(k), dict) else v
    return a
over.pop("$schema", None)
json.dump(merge(base, over), open(base_p, "w"), indent=2)
subprocess.run(["sh", os.path.join(root, "tools/myday-page.sh")], check=True)
print(f"::notice title=My Day config::{base['productName']} {base['identifier']} {base['version']}")
