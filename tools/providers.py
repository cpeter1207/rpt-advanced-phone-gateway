"""Extract signed native prerequisites in an isolated CI workspace."""

import hashlib
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ARCHIVE = "https://cpeter1207.github.io/USBRadioPlus"
# USBRadioPlus release key A0D5 A79E 0F5C 45E9 E636 7995 0951 502B AC79 5E55.
KEY_SHA256 = "5b02cd45e62d65e93541ad0ad3f55598cdd05f1a8c175f6407c018b72422524b"
CONTROLLER = "0.1.0~alpha30-1"
GATEWAY_PCM = "0.1.0~alpha2-1"
PROVIDERS = {
    "librptadv-product-dev": CONTROLLER,
    "librptadv-jitter-adapter-dev": CONTROLLER,
    "librptadv-jitter-adapter1": CONTROLLER,
    "librptadv-sip-adapter2": "0",
    "librptadv-gateway-pcm-dev": GATEWAY_PCM,
    "librptadv-gateway-pcm1": GATEWAY_PCM,
    "librptadv-iax2-client-dev": "0.1.0~alpha16",
    "librptadv-iax2-client2": "0.1.0~alpha16",
    "librptadv-codec-dev": "0.1.0~alpha2",
    "librptadv-codec-g7111": "0.1.0~alpha2",
    "librptadv-codec-gsm1": "0.1.0~alpha2",
    "librptadv-codec-pcm1": "0.1.0~alpha2",
    "librptadv-codec-spandsp1": "0.1.0~alpha2",
    "librptadv-codec-ilbc1": "0.1.0~alpha2",
    "librptadv-ilbc2-2": "0.1.0~alpha2",
    "libusbradioplus-product-dev": "0.1.0~alpha40-1",
    "libsofia-sip-ua0": "1.13.19",
}


def read(*args):
    return subprocess.check_output(args, text=True).strip()


def extract(packages, destination):
    """Verify the native package set and companion package versions together."""
    arch = read("dpkg", "--print-architecture")
    selected = {}
    for archive in packages.glob("*.deb"):
        name = read("dpkg-deb", "-f", archive, "Package")
        version = read("dpkg-deb", "-f", archive, "Version")
        if read("dpkg-deb", "-f", archive, "Architecture") != arch:
            raise ValueError("foreign SDK architecture")
        if name not in PROVIDERS or name in selected:
            raise ValueError("unexpected or duplicate SDK input")
        subprocess.run(
            ["dpkg", "--compare-versions", version, "ge", PROVIDERS[name]], check=True
        )
        selected[name] = (version, archive)
    if selected.keys() != PROVIDERS.keys():
        raise ValueError("incomplete SDK package set")
    if len({selected[n][0] for n, v in PROVIDERS.items() if v == CONTROLLER}) != 1:
        raise ValueError("mixed controller releases")
    if (
        selected["librptadv-gateway-pcm-dev"][0]
        != selected["librptadv-gateway-pcm1"][0]
    ):
        raise ValueError("mixed gateway PCM releases")
    for version, archive in selected.values():
        print(archive.name, version)
        subprocess.run(["dpkg-deb", "-x", archive, destination], check=True)


def update_signed_index(apt, root):
    """Retry CDN generation skew, never accepting an unauthenticated index."""
    for delay in (0, 5, 15, 30):
        if delay:
            time.sleep(delay)
        lists = Path(tempfile.mkdtemp(prefix="lists-", dir=root))
        lists.chmod(0o755)
        (lists / "partial").mkdir()
        attempt = [*apt, "-o", f"Dir::State::lists={lists}"]
        result = subprocess.run(
            [*attempt, "update"],
            cwd=root,
            env={**os.environ, "LC_ALL": "C"},
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            check=False,
        )
        print(result.stdout, end="", flush=True)
        if result.returncode == 0:
            return attempt
        if delay != 30 and (
            "File has unexpected size" in result.stdout
            or "Hash Sum mismatch" in result.stdout
        ):
            continue
        result.check_returncode()


def prepare(destination):
    """Use only the project's signed APT index, without installing a service."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.exists():
        raise ValueError("clear incomplete SDK staging before retrying")
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        root = Path(temporary).resolve()
        # APT's verifier may run under _apt even in a root-owned CI container.
        root.chmod(0o755)
        key = root / "archive.gpg"
        subprocess.run(
            ["curl", "-fsSL", f"{ARCHIVE}/usbradioplus-archive-keyring.gpg", "-o", key],
            check=True,
        )
        if hashlib.sha256(key.read_bytes()).hexdigest() != KEY_SHA256:
            raise ValueError("unexpected signing key")
        key.chmod(0o644)
        source = root / "release.list"
        source.write_text(f"deb [signed-by={key}] {ARCHIVE} trixie main\n")
        (root / "archives/partial").mkdir(parents=True)
        config = root / "apt.conf"
        config.write_text(
            "#clear APT::Update::Post-Invoke;\n#clear APT::Update::Post-Invoke-Success;\n"
        )
        apt = [
            "apt-get",
            "-c",
            str(config),
            "-o",
            f"Dir::Cache::archives={root / 'archives'}",
            "-o",
            f"Dir::Etc::sourcelist={source}",
            "-o",
            "Dir::Etc::sourceparts=-",
            "-o",
            "Dir::State::status=/dev/null",
            "-o",
            "APT::Update::Error-Mode=any",
            "-o",
            "Dir::Cache::pkgcache=",
            "-o",
            "Dir::Cache::srcpkgcache=",
        ]
        apt = update_signed_index(apt, root)
        subprocess.run([*apt, "download", *PROVIDERS], cwd=root, check=True)
        sdk = root / "sdk"
        extract(root, sdk)
        (sdk / ".ready").touch()
        sdk.rename(destination)


if __name__ == "__main__":
    prepare(Path(sys.argv[1]))
