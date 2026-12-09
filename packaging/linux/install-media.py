"""Install verified offline speech assets alongside the Crafting Table center."""
import argparse
import hashlib
import platform
from pathlib import Path
import shutil
import tarfile
import tempfile
from urllib.request import urlopen

RELEASE = "v2.0.3"
RUNTIMES = {
    "x86_64": (
        "linux-x64-shared-no-tts", 27264882,
        "c16987540bc90cd10bab271023b2dcfb0864892b5af74cb1c9a9c7f1c4efe3af",
    ),
    "aarch64": (
        "linux-aarch64-shared-cpu", 29516176,
        "c42748225180235bdd4ba10f8c4575b54beb8d5b26a5303bb3051026a0fe4e53",
    ),
}
MODEL_REPO = "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17"
MODEL_REVISION = "2365baeacb507f821a0c8120fcee3d484dba7a07"
MODEL_FILES = {
    "model.int8.onnx": (239233841, "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51"),
    "tokens.txt": (315894, "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc"),
}
RUNTIME_FILES = {"bin/sherpa-onnx-offline": 0o755, "lib/libonnxruntime.so": 0o644}
DESTINATION = Path("/usr/local/lib/crafting-table/sensevoice")


def copy_verified(local, url, destination, size, digest):
    name = destination.name
    with (local.open("rb") if local else urlopen(url, timeout=35)) as source, destination.open("wb") as output:
        total = 0
        check = hashlib.sha256()
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            total += len(chunk)
            if total > size:
                raise ValueError(f"{name} 超过该版本的预期大小。")
            check.update(chunk)
            output.write(chunk)
        if total != size or check.hexdigest() != digest:
            raise ValueError(f"{name} 完整性校验未通过。")
    destination.chmod(0o644)


def install(destination, assets):
    suffix, size, digest = RUNTIMES[platform.machine()]
    release = f"sherpa-onnx-{RELEASE}-{suffix}"
    asset = f"{release}.tar.bz2"
    runtime_url = f"https://github.com/k2-fsa/sherpa-onnx/releases/download/{RELEASE}/{asset}"
    model_url = f"https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}"
    stamp = f"{RELEASE} {MODEL_REVISION}\n"
    if destination.exists():
        marker = destination / "version"
        if (marker.is_file() and marker.read_text(encoding="ascii") == stamp
                and all((destination / name).is_file() for name in (*RUNTIME_FILES, *MODEL_FILES))):
            print(f"离线语音组件已就绪。{destination}")
            return
        raise ValueError(f"{destination} 已有语音组件，请为所选版本指定另一目录。")
    created_parent = not destination.parent.exists()
    destination.parent.mkdir(parents=True, exist_ok=True)
    if created_parent:
        destination.parent.chmod(0o755)
    with tempfile.TemporaryDirectory(prefix=".speech-", dir=destination.parent) as folder:
        scratch = Path(folder)
        stage = scratch / "sensevoice"
        stage.mkdir(mode=0o755)
        stage.chmod(0o755)
        archive = scratch / asset
        print(f"准备 {asset} 和约 240 MB 的中文、英文语音模型。", flush=True)
        copy_verified(assets / asset if assets else None, runtime_url, archive, size, digest)
        with tarfile.open(archive, "r:bz2") as bundle:
            for name, mode in RUNTIME_FILES.items():
                target = stage / name
                target.parent.mkdir(mode=0o755, exist_ok=True)
                target.parent.chmod(0o755)
                with bundle.extractfile(f"{release}/{name}") as source, target.open("wb") as output:
                    shutil.copyfileobj(source, output)
                target.chmod(mode)
        for name, (size, digest) in MODEL_FILES.items():
            copy_verified(assets / name if assets else None,
                          f"{model_url}/{name}?download=true", stage / name, size, digest)
        (stage / "version").write_text(stamp, encoding="ascii")
        (stage / "version").chmod(0o644)
        stage.rename(destination)
    print(f"离线语音组件已就绪。{destination}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, help="使用已下载的发行包、model.int8.onnx 和 tokens.txt")
    parser.add_argument("--destination", type=Path, default=DESTINATION,
                        help="写入其他目录后，用 CRAFTING_TABLE_SENSEVOICE_DIR 启用")
    args = parser.parse_args()
    if platform.system() != "Linux" or platform.machine() not in RUNTIMES:
        parser.error("此安装工具支持 x86_64 和 aarch64 Linux。")
    try:
        install(args.destination.resolve(), args.assets)
    except (OSError, ValueError, KeyError, tarfile.TarError) as problem:
        parser.exit(1, f"无法安装离线语音组件。{problem}\n")


if __name__ == "__main__":
    main()
