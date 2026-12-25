# SPDX-License-Identifier: Apache-2.0
"""One version throughout: every number of this version in the files below is the module's, the one
of the package (i3cm/module.ts). A number left behind when the version is raised fails here.

    python3 -I -B tests/version/test_version.py
"""

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
V = r"([0-9]+\.[0-9]+\.[0-9]+[0-9A-Za-z.-]*?)"
PANEHOST, DRONE = rf"localhost/i3cm-flotte-panehost:{V}(?![0-9A-Za-z.-])", rf"localhost/i3cm-flotte-drone:{V}(?![0-9A-Za-z.-])"
CARGO, INIT = rf'(?m)^version = "{V}"$', rf'(?m)^__version__ = "{V}"$'
# file: patterns whose group is the version, each with how often it stands there at least
PLACES = {
    "docs/operator/drone.md": {rf"\*\*Version {V}, before 1\.0": 1, rf"--branch v{V}(?![0-9A-Za-z.-])": 1,
                               PANEHOST: 1, DRONE: 2},
    "docs/operator/panehost.md": {rf"version `{V}`": 1, PANEHOST: 1},
    "deploy/compose.example.yaml": {PANEHOST: 2, DRONE: 2},
    "panehost/__init__.py": {INIT: 1},
    "ops/Cargo.toml": {CARGO: 1},
    "drone/Cargo.toml": {CARGO: 1},
    "tests/mock-kernel/Cargo.toml": {CARGO: 1},
}


def read(name: str) -> str:
    return (ROOT / name).read_text(encoding="utf-8")


def package_version() -> str:
    return re.search(rf'export const module = \{{ name: "flotte".*? version: "{V}"', read("i3cm/module.ts")).group(1)


def problems(name: str, text: str, version: str) -> list:
    found = []
    for pattern, least in PLACES[name].items():
        numbers = [m.group(1) for m in re.finditer(pattern, text)]
        if len(numbers) < least:
            found.append(f"{name}: {len(numbers)} instead of {least} places like {pattern}")
        found += [f"{name}: {n} instead of {version}" for n in numbers if n != version]
    return found


class Version(unittest.TestCase):
    def test_every_place_names_the_version_of_the_package(self):
        self.assertEqual([p for name in PLACES for p in problems(name, read(name), package_version())], [])

    def test_each_single_place_left_behind_is_found(self):
        version = package_version()
        for name, patterns in PLACES.items():
            text = read(name)
            for pattern in patterns:
                for m in re.finditer(pattern, text):
                    with self.subTest(file=name, place=m.group(0)):
                        old = text[:m.start(1)] + "0.0.1" + text[m.end(1):]
                        self.assertEqual(problems(name, old, version), [f"{name}: 0.0.1 instead of {version}"])

    def test_a_place_that_is_gone_is_found(self):
        for name, patterns in PLACES.items():
            for pattern in patterns:
                with self.subTest(file=name, pattern=pattern):
                    self.assertTrue(problems(name, re.sub(pattern, "", read(name)), package_version()))


if __name__ == "__main__":
    unittest.main()
