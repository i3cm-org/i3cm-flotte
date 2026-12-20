# SPDX-License-Identifier: Apache-2.0
"""Test helper: seal a code for a drone's key, as the page does, and open it again.

    python3 tests/seal.py --key <sealKey> --agent <agent id>  < code

reads the code from standard input and prints the sealed code (Base64), ready for
the operation ``deliverCode {agent, sealed}``. The format: an ephemeral P-256 key,
ECDH with the drone's key (``sealKey``, Base64 of the uncompressed point), HKDF-SHA-256
of the shared x coordinate (empty salt, info ``i3cm-flotte seal v1``, 32 bytes),
AES-256-GCM with a random 12-byte nonce and the agent's id as additional data;
sealed = Base64(ephemeral public point || nonce || ciphertext with tag).

The shared test vector is ``tests/vectors/seal.json``. Needs ``cryptography``
(Debian: python3-cryptography). Not part of the module or the images' runtime.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import sys

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

INFO = b"i3cm-flotte seal v1"
POINT, NONCE, TAG = 65, 12, 16
VECTOR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "vectors", "seal.json")


def load_vector() -> dict:
    with open(VECTOR, encoding="utf-8") as fh:
        return json.load(fh)


def private_key(hex_scalar: str) -> ec.EllipticCurvePrivateKey:
    """A P-256 private key from its scalar in hex (as the vector gives it)."""
    return ec.derive_private_key(int(hex_scalar, 16), ec.SECP256R1())


def public_b64(key: ec.EllipticCurvePrivateKey) -> str:
    return base64.b64encode(_point(key.public_key())).decode("ascii")


def _point(public: ec.EllipticCurvePublicKey) -> bytes:
    return public.public_bytes(serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint)


def _aead_key(private: ec.EllipticCurvePrivateKey, public: ec.EllipticCurvePublicKey) -> bytes:
    shared = private.exchange(ec.ECDH(), public)
    return HKDF(algorithm=hashes.SHA256(), length=32, salt=b"", info=INFO).derive(shared)


def seal(seal_key: str, agent: str, code: str, ephemeral: ec.EllipticCurvePrivateKey | None = None,
         nonce: bytes | None = None) -> str:
    """Seal ``code`` for ``seal_key`` and ``agent``; ephemeral key and nonce are random unless given."""
    public = ec.EllipticCurvePublicKey.from_encoded_point(ec.SECP256R1(), base64.b64decode(seal_key))
    ephemeral = ephemeral or ec.generate_private_key(ec.SECP256R1())
    nonce = nonce if nonce is not None else os.urandom(NONCE)
    if len(nonce) != NONCE:
        raise ValueError("the nonce has 12 bytes")
    ciphertext = AESGCM(_aead_key(ephemeral, public)).encrypt(nonce, code.encode("utf-8"), agent.encode("utf-8"))
    return base64.b64encode(_point(ephemeral.public_key()) + nonce + ciphertext).decode("ascii")


def open_sealed(private: ec.EllipticCurvePrivateKey, sealed: str, agent: str) -> str:
    """Open a sealed code with the recipient's private key; raises on any failure."""
    raw = base64.b64decode(sealed, validate=True)
    if len(raw) <= POINT + NONCE + TAG or raw[0] != 4:
        raise ValueError("not a sealed code")
    ephemeral = ec.EllipticCurvePublicKey.from_encoded_point(ec.SECP256R1(), raw[:POINT])
    nonce, ciphertext = raw[POINT:POINT + NONCE], raw[POINT + NONCE:]
    return AESGCM(_aead_key(private, ephemeral)).decrypt(nonce, ciphertext, agent.encode("utf-8")).decode("utf-8")


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="seal.py", description="Seal a code (read from standard input) for a drone.")
    p.add_argument("--key", required=True, help="the fleet's sealKey (Base64)")
    p.add_argument("--agent", required=True, help="the id of the flotte agent")
    args = p.parse_args(argv)
    code = sys.stdin.readline(1024).strip()
    if not code:
        print("seal.py: no code on standard input", file=sys.stderr)
        return 2
    print(seal(args.key, args.agent, code))
    return 0


if __name__ == "__main__":
    sys.exit(main())
