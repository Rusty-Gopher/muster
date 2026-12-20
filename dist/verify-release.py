"""Rebuild twice from local sources. Never install or publish."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import quote


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write(path, data):
    path.write_text(json.dumps(data, sort_keys=True, indent=2) + "\n")


def build(root):
    for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
        shutil.copy(name, root)
    shutil.copytree("crates", root / "crates")
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    flags = f"--remap-path-prefix={root}=/build --remap-path-prefix={cargo}=/cargo"
    env = dict(os.environ, RUSTFLAGS=flags, CARGO_TARGET_DIR=str(root / "target"))
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    log = run(*command, cwd=root, env=env)
    events = map(json.loads, log.splitlines())
    ids = {e["package_id"] for e in events if e["reason"] == "compiler-artifact"}
    meta = json.loads(run("cargo", "metadata", "--locked", "--offline",
                          "--format-version=1", cwd=root, env=env))
    components = []
    for package in meta["packages"]:
        if package["id"] in ids:
            name, version = package["name"], package["version"]
            components.append(dict(type="library" if name != "muster" else "application",
                                   name=name, version=version,
                                   purl=f"pkg:cargo/{name}@{quote(version)}"))
    if len(components) != len(ids) or len(ids) > 60:
        raise SystemExit(f"Check dependency count and metadata ({len(ids)} crates)")
    binary = root / "target" / args.target / "release" / "muster"
    return binary, components


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path, help="new directory")
parser.add_argument("--target", default="x86_64-unknown-linux-gnu",
                    choices=["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"])
parser.add_argument("--sign", help="owner-selected GPG fingerprint")
args = parser.parse_args()
out = args.output.resolve()
os.chdir(Path(__file__).resolve().parents[1])
command = ["cargo", "build", "--release", "--locked", "--offline",
           "--target", args.target, "--message-format=json"]
out.mkdir(mode=0o700)
with tempfile.TemporaryDirectory() as tmp:
    roots = [Path(tmp) / name for name in ("first", "second")]
    for root in roots:
        root.mkdir()
    first, components = build(roots[0])
    second, other = build(roots[1])
    if digest(first) != digest(second) or components != other:
        raise SystemExit("Rebuild mismatch")
    shutil.copy(first, out / "muster")
    shutil.copyfile("dist/Apache-2.0.txt", out / "LICENSE")
    for asset in ("muster.1", "muster.bash"):
        shutil.copyfile(Path("dist") / asset, out / asset)
    write(out / "sbom.cdx.json", dict(bomFormat="CycloneDX", specVersion="1.5",
                                      version=1, components=components))
    write(out / "provenance.json", dict(
        commit=run("git", "rev-parse", "HEAD"),
        dirty=bool(run("git", "status", "--porcelain", "--", "crates", "Cargo.*", "rust-toolchain.toml", "dist", "LICENSE")),
        sources={str(p.relative_to(roots[0])): digest(p) for p in roots[0].rglob("*")
                 if p.is_file() and p.relative_to(roots[0]).parts[0] != "target"},
        rustc=run("rustc", "-vV"), cargo=run("cargo", "-V"), command=command,
        remapped=["source root to /build", "cargo home to /cargo"],
        builds=[digest(first), digest(second)]))
    print(len(components), "crates,", first.stat().st_size, "bytes,", digest(first))
manifest = out / "SHA256SUMS"
manifest.write_text("".join(f"{digest(p)}  {p.name}\n" for p in sorted(out.iterdir())))
if args.sign:
    subprocess.run(["gpg", "--local-user", args.sign, "--detach-sign", str(manifest)], check=True)
    subprocess.run(["gpg", "--verify", str(manifest) + ".sig", str(manifest)], check=True)
subprocess.run(["sha256sum", "--check", manifest.name], cwd=out, check=True)
