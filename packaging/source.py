"""Create the Arch source snapshot from the repository root."""
import json
from pathlib import Path
import subprocess
import tarfile
import gzip

metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--locked", "--format-version", "1"]))
texts = {}
for crate in metadata["packages"]:
    if crate["id"] == metadata["resolve"]["root"]:
        name = f'{crate["name"]}-{crate["version"]}'
        continue
    directory = Path(crate["manifest_path"]).parent
    files = sorted(p for p in directory.iterdir() if p.is_file() and
                   p.name.lower().startswith(("license", "notice", "copying", "copyright")))
    if not files:
        raise ValueError(f"Missing license for {directory.name}")
    for path in files:
        label = f'{directory.name} ({crate["license"]}) / {path.name}'
        texts.setdefault(path.read_text().strip(), []).append(label)

out = Path("target/arch/out")
out.mkdir(parents=True, exist_ok=True)
notices = out.parent / "THIRD-PARTY-NOTICES.txt"
notices.write_text("Rust dependency licenses and notices\n" + "".join(
    "\n" + "\n".join(labels) + "\n\n" + body + "\n" for body, labels in texts.items()
))

def normalize(info):
    info.uid = info.gid = info.mtime = 0
    info.uname = info.gname = ""
    info.mode = 0o644
    return info

paths = subprocess.check_output([
    "git", "ls-files", "-z", "--", "Cargo.toml", "Cargo.lock", "LICENSE", "README.md",
    "src", "tests", "config/default.toml", "packaging/*.desktop", "packaging/*.svg",
]).decode().split("\0")[:-1]
with gzip.GzipFile(out / f"{name}.tar.gz", "wb", mtime=0) as stream:
    with tarfile.open(fileobj=stream, mode="w|") as archive:
        for path in paths:
            archive.add(path, f"{name}/{path}", filter=normalize)
        archive.add(notices, f"{name}/{notices.name}", filter=normalize)
