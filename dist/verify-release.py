"""Rebuild twice from local sources. Never install or publish."""
import argparse
import gzip
import hashlib
import tarfile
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
    # Only the reviewed fictional starter may be embedded by inventory init.
    sample = Path("examples/inventory.example.yaml")
    (root / "examples").mkdir()
    shutil.copyfile(sample, root / sample)
    if digest(root / sample) != "88fd8a632e6245ad43376c00ca36439bfbb708267d4e7ff8a6215a8eac88941d":
        raise SystemExit("Review the example inventory for private data before packaging")
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    flags = f"--remap-path-prefix={root}=/build --remap-path-prefix={cargo}=/cargo"
    env = dict(os.environ, RUSTFLAGS=flags, CARGO_TARGET_DIR=str(root / "target"),
               MUSTER_RELEASE_BUILD="1")
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    log = run(*command, cwd=root, env=env)
    events = map(json.loads, log.splitlines())
    ids = {e["package_id"] for e in events if e["reason"] == "compiler-artifact"}
    meta = json.loads(run("cargo", "metadata", "--locked", "--offline",
                          "--format-version=1", cwd=root, env=env))
    components = []
    notices = []
    for package in meta["packages"]:
        if package["id"] in ids:
            name, version = package["name"], package["version"]
            if package["source"]:
                folder = Path(package["manifest_path"]).parent
                files = {f.name.lower(): f for f in folder.iterdir() if f.is_file()}
                # Prefer MIT when the dependency offers a choice.
                license_file = "license-mit" if "MIT" in package["license"] else "license-apache"
                if name == "close_fds" and package["license"] == "MIT":
                    license_file = "license"
                if license_file not in files:
                    raise SystemExit(f"Review license for {name} {version}")
                notices.append(f"{name} {version}\n{files[license_file].read_text()}")
                for extra in ("notice", "notice.txt", "license-third-party", "license-unicode"):
                    if extra in files:
                        notices.append(files[extra].read_text())
            components.append(dict(type="library" if name != "muster" else "application",
                                   name=name, version=version,
                                   purl=f"pkg:cargo/{name}@{quote(version)}"))
    if len(components) != len(ids) or len(ids) > 60:
        raise SystemExit(f"Check dependency count and metadata ({len(ids)} crates)")
    binary = root / "target" / args.target / "release" / "muster"
    return binary, components, notices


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
    first, components, notices = build(roots[0])
    second, other, other_notices = build(roots[1])
    if digest(first) != digest(second) or components != other or notices != other_notices:
        raise SystemExit("Rebuild mismatch")
    version = next(c["version"] for c in components if c["name"] == "muster")
    platform = "linux-" + args.target.split("-")[0]
    stem = f"muster-v{version}-{platform}"
    bundle = Path(tmp) / stem
    bundle.mkdir()
    shutil.copy(first, out / f"muster-{platform}")
    shutil.copy(first, bundle / "muster")
    shutil.copyfile("LICENSE", bundle / "LICENSE")
    (bundle / "THIRD-PARTY-NOTICES").write_text("\n\n".join(notices))
    for asset in ("muster.1", "muster.bash"):
        shutil.copyfile(Path("dist") / asset, bundle / asset)
    with (out / f"{stem}.tar.gz").open("wb") as stream:
        with gzip.GzipFile(filename="", fileobj=stream, mode="wb", mtime=0) as compressed:
            with tarfile.open(fileobj=compressed, mode="w") as archive:
                for asset in sorted(bundle.iterdir()):
                    info = tarfile.TarInfo(f"{stem}/{asset.name}")
                    info.size = asset.stat().st_size
                    info.mode = 0o755 if asset.name == "muster" else 0o644
                    with asset.open("rb") as src:
                        archive.addfile(info, src)
    write(out / f"muster-v{version}.sbom.json", dict(bomFormat="CycloneDX", specVersion="1.5",
                                      version=1, components=components))
    write(out / "provenance.json", dict(
        commit=run("git", "rev-parse", "HEAD"),
        dirty=bool(run("git", "status", "--porcelain", "--", "crates", "Cargo.*", "rust-toolchain.toml", "dist", "examples/inventory.example.yaml", "LICENSE")),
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
