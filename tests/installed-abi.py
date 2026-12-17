"""Prove which SIP ABI the optimized extracted executable actually maps."""

import base64
import hashlib
import json
import os
import pwd
import socket
import struct
import subprocess
import sys
import uuid
from pathlib import Path


def send(conn, record):
    packet = json.dumps(record).encode()
    conn.sendall(struct.pack("!I", len(packet)) + packet)


def receive(reader):
    size = struct.unpack("!I", reader.read(4))[0]
    assert 0 < size <= 8192
    return json.loads(reader.read(size))


def mapped_sip_abi(binary):
    provider = Path(os.environ["RPTADV_SIP_TEST_PROVIDER"]).resolve(strict=True)
    original = provider.stat()
    with provider.open("rb") as image:
        expected = hashlib.file_digest(image, "sha256").hexdigest()
    private = os.environ["RPT_ADVANCED_LIBDIR"]
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as registrar:
        registrar.bind(("127.0.0.1", 0))
        registrar.settimeout(4)
        conn, inherited = socket.socketpair()
        with (
            conn,
            inherited,
            subprocess.Popen(
                [binary, pwd.getpwuid(os.getuid()).pw_name, private, provider],
                stdin=inherited,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ) as child,
            conn.makefile("rb") as reader,
        ):
            try:
                inherited.close()
                conn.settimeout(4)
                send(conn, {"versions": [1]})
                assert receive(reader) == {"version": 1}
                worker = receive(reader)["worker"]
                grant = {
                    field: str(uuid.uuid4())
                    for field in ("station", "port_id", "account_id", "request_id")
                }
                send(
                    conn,
                    {
                        "op": "register_bidirectional",
                        "grant": dict(grant, worker=worker, generation=1),
                        "account": {
                            "protocol": "sip",
                            "server": "127.0.0.1",
                            "port": registrar.getsockname()[1],
                            "username": "packaged-fixture",
                            "credential_b64": base64.b64encode(
                                b"fixture-only"
                            ).decode(),
                            "jitter_ms": [20, 40, 100],
                        },
                    },
                )
                assert registrar.recv(8192).startswith(b"REGISTER ")
                maps = Path(f"/proc/{child.pid}/maps").read_text()
                entries = [
                    line.split(maxsplit=5)
                    for line in maps.splitlines()
                    if "/librptadv_sip_adapter.so." in line
                ]
                assert entries and any("x" in row[1] for row in entries)
                assert all(row[5] == str(provider) for row in entries)
                assert all(int(row[4]) == original.st_ino for row in entries)
                assert original.st_ino == provider.stat().st_ino
                with provider.open("rb") as image:
                    assert hashlib.file_digest(image, "sha256").hexdigest() == expected
                print(f"phone_packaged_sip_abi_maps_exact_provider sha256={expected}")
            finally:
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=4)


if __name__ == "__main__":
    mapped_sip_abi(sys.argv[1])
