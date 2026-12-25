"""Collect notices from the exact Cargo packages used for this host."""
import json
import pathlib
import subprocess
import os

os.chdir(pathlib.Path(__file__).resolve().parents[1])


def output(*args):
    return subprocess.check_output(args, encoding="utf-8")


host = next(line.split(": ")[1] for line in output("rustc", "-vV").splitlines()
            if line.startswith("host: "))
metadata = json.loads(output("cargo", "metadata", "--locked", "--format-version", "1",
                             "--filter-platform", host))
notices = []
for package in metadata["packages"]:
    if package["source"] is None:
        continue
    root = pathlib.Path(package["manifest_path"]).parent
    files = {path for path in root.iterdir() if path.is_file() and
             path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))}
    if package["license_file"]:
        files.add(root / package["license_file"])
    title = f"{package['name']} {package['version']}  {package['license'] or ''}"
    url = f"https://crates.io/crates/{package['name']}/{package['version']}"
    notices.extend([title, url])
    for path in sorted(files):
        if path.is_file():
            notices.append(path.read_text(encoding="utf-8", errors="replace"))
    notices.append("-" * 72)
pathlib.Path("target/THIRD-PARTY.txt").write_text("\n".join(notices), encoding="utf-8")
