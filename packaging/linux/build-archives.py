"""Package Crafting Table's two Linux targets from a Cargo release target directory."""
import argparse
import gzip
import io
from pathlib import Path
import tarfile
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
TARGETS = {"x86_64-unknown-linux-gnu": 62, "aarch64-unknown-linux-gnu": 183}


def package(target, machine, version, target_dir, output):
    name = f"crafting-table-{version}-{target}"
    binaries = [target_dir / target / "release" / binary
                for binary in ("crafting-table-center", "crafting-table-worker")]
    executables = [*binaries, HERE / "install-server.sh"]
    files = [*executables, HERE / "install_server.py", HERE / "public_https.py", HERE / "INSTALL.md",
             HERE / "crafting-table-center.service", HERE / "crafting-table-worker.service",
             HERE / "crafting-table-https.service",
             HERE.parent / "backup_center.py"]
    for binary in binaries:
        with binary.open("rb") as stream:
            header = stream.read(20)
        if header[:6] != b"\x7fELF\x02\x01" or int.from_bytes(header[18:20], "little") != machine:
            raise ValueError(f"{binary} is not a 64-bit {target} ELF")
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as staging:
        destination = Path(staging) / (name + ".tar.gz")
        with destination.open("wb") as file, gzip.GzipFile(filename="", fileobj=file, mode="wb", mtime=0) as compressed:
            with tarfile.open(fileobj=compressed, mode="w") as archive:
                for source in files:
                    item = tarfile.TarInfo(name + "/" + source.name)
                    item.mode = 0o755 if source in executables else 0o644
                    if source in binaries:
                        item.size = source.stat().st_size
                        with source.open("rb") as data:
                            archive.addfile(item, data)
                    else:
                        data = source.read_bytes().replace(b"\r\n", b"\n")
                        item.size = len(data)
                        archive.addfile(item, io.BytesIO(data))
        destination.replace(output / destination.name)
        print(output / destination.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=PROJECT / "dist")
    args = parser.parse_args()
    with (PROJECT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    for target, machine in TARGETS.items():
        package(target, machine, version, args.target_dir, args.out)
