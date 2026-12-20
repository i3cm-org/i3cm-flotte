# SPDX-License-Identifier: Apache-2.0
"""The sealing helper (``tests/seal.py``) against the shared vector (``tests/vectors/seal.json``)."""

from __future__ import annotations

import base64
import os
import subprocess
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

try:
    import seal as helper
except ImportError:  # pragma: no cover - the test image carries python3-cryptography
    helper = None


@unittest.skipUnless(helper, "python3-cryptography not installed")
class SealVector(unittest.TestCase):
    def setUp(self):
        self.v = helper.load_vector()

    def test_the_vector_is_reproduced(self):
        v = self.v
        self.assertEqual(helper.public_b64(helper.private_key(v["recipientPrivateKey"])), v["sealKey"])
        sealed = helper.seal(v["sealKey"], v["agent"], v["code"],
                             ephemeral=helper.private_key(v["ephemeralPrivateKey"]),
                             nonce=base64.b64decode(v["nonce"]))
        self.assertEqual(sealed, v["sealed"])

    def test_the_vector_opens(self):
        v = self.v
        key = helper.private_key(v["recipientPrivateKey"])
        self.assertEqual(helper.open_sealed(key, v["sealed"], v["agent"]), v["code"])
        with self.assertRaises(Exception):
            helper.open_sealed(key, v["sealed"], "0190a0b0-0000-7000-8000-00000000000b")

    def test_a_fresh_seal_opens(self):
        v = self.v
        sealed = helper.seal(v["sealKey"], v["agent"], "inv_other-code")
        self.assertNotEqual(sealed, helper.seal(v["sealKey"], v["agent"], "inv_other-code"))
        self.assertEqual(helper.open_sealed(helper.private_key(v["recipientPrivateKey"]), sealed, v["agent"]),
                         "inv_other-code")

    def test_command_line(self):
        v = self.v
        proc = subprocess.run([sys.executable, "-I", "-B", helper.__file__, "--key", v["sealKey"],
                               "--agent", v["agent"]], input=v["code"] + "\n", capture_output=True,
                              text=True, timeout=20)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(helper.open_sealed(helper.private_key(v["recipientPrivateKey"]), proc.stdout.strip(),
                                            v["agent"]), v["code"])
        self.assertNotIn(v["code"], proc.stdout + proc.stderr)


if __name__ == "__main__":
    unittest.main()
