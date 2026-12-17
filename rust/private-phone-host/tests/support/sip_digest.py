"""Shared synthetic SIP registrar and proxy challenge verifier."""

import hashlib
import re
import sys

IDENTITY = ("synthetic", "synthetic-test-secret")


def digest_ok(header, method, identity=IDENTITY, realm="fixture"):
    # Match only the synthetic credential; never print an auth header on failure.
    fields = {
        key: quoted or token
        for key, quoted, token in re.findall(r'(\w+)=(?:"([^"]*)"|([^, ]+))', header)
    }

    def md5(text):
        return hashlib.md5(text.encode(), usedforsecurity=False).hexdigest()

    first = md5(f"{identity[0]}:{realm}:{identity[1]}")
    last = md5(f"{method}:{fields.get('uri', '')}")
    if fields.get("qop"):
        value = f"{first}:fixture-nonce:{fields['nc']}:{fields['cnonce']}:auth:{last}"
    else:
        value = f"{first}:fixture-nonce:{last}"
    return (
        fields.get("username") == identity[0]
        and fields.get("realm") == realm
        and fields.get("response") == md5(value)
    )


if __name__ == "__main__":
    accepted = any(
        digest_ok(header, "REGISTER", ("desk", "fixture-only"), realm=sys.argv[1])
        for header in sys.stdin.read().splitlines()
    )
    sys.exit(0 if accepted else 1)
