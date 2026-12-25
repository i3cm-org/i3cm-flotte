# SPDX-License-Identifier: Apache-2.0
"""One version throughout: every number of this version in the files below is the module's, the one
of the package (i3cm/module.ts). A number left behind when the version is raised fails here. In the
run of a tag, the tag must be `v` and that version, and neither its release notes nor the list of them
in docs/README.md may say "in preparation" of it.

    python3 -I -B tests/version/test_version.py
"""

import os
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
V = r"([0-9]+\.[0-9]+\.[0-9]+[0-9A-Za-z.-]*?)"
PANEHOST, DRONE = rf"localhost/i3cm-flotte-panehost:{V}(?![0-9A-Za-z.-])", rf"localhost/i3cm-flotte-drone:{V}(?![0-9A-Za-z.-])"
CARGO, INIT = rf'(?m)^version = "{V}"$', rf'(?m)^__version__ = "{V}"$'
# file: patterns whose group is the version, each with how often it stands there at least
PLACES = {
    "README.md": {rf"The module `flotte` \({V}, before 1\.0\)": 1, rf"This tree is version {V}(?![0-9A-Za-z-])": 1,
                  rf"docs/release-notes/{V}\.md": 2},
    "docs/README.md": {rf"are at version {V} \(before 1\.0": 1, rf"see \[release-notes/{V}\.md\]": 1,
                       rf"the module `flotte` \({V}, needs kernel": 1, rf"how to upgrade \| \[release-notes/{V}\.md\]": 1},
    # the package of the version before, the way back, stands in the same page and is no place
    "docs/operator/module-install.md": {rf"(?m)^flotte {V} needs": 1, rf"does with flotte {V} \|": 1,
                                        rf"module check /check/flotte-{V}\.tar\.gz": 1,
                                        rf"(?m)^   i3cm-server module install flotte-{V}\.tar\.gz$": 1,
                                        rf"leaves flotte {V} in": 1, rf"and flotte {V} is not loaded": 1,
                                        rf"recorded for the module, {V}, is newer": 1},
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


def notes_of(version: str):
    path = ROOT / "docs" / "release-notes" / f"{version}.md"
    return path.read_text(encoding="utf-8") if path.is_file() else None


def tag_problems(ref_type: str, ref_name: str, version: str, notes, listed: str = "") -> list:
    """What speaks against this tag; nothing on a branch. `notes`: None when there are none;
    `listed`: the page that lists the release notes."""
    if ref_type != "tag":
        return []
    found = [] if ref_name == f"v{version}" else [f"tag {ref_name}, but the package is version {version}"]
    if notes is None:
        found.append(f"no release notes {version}.md")
    elif re.search(r"in\s+preparation", notes, re.IGNORECASE):
        found.append(f"the release notes {version}.md still say: in preparation")
    if re.search(rf"in\s+preparation:[^|\n]*release-notes/{re.escape(version)}\.md", listed, re.IGNORECASE):
        found.append(f"docs/README.md still lists {version} as in preparation")
    return found


class Version(unittest.TestCase):
    def test_a_tag_is_the_version_of_the_package_and_its_notes_are_ready(self):
        version = package_version()
        env = os.environ
        self.assertEqual(tag_problems(env.get("GITHUB_REF_TYPE", ""), env.get("GITHUB_REF_NAME", ""), version, notes_of(version),
                                      read("docs/README.md")), [])

    def test_a_tag_that_does_not_fit_is_found(self):
        draft = "# flotte 1.2.3\n\n> **In preparation,** not released.\n"
        for ref, notes, least in (("v1.2.3", "# flotte 1.2.3\n", 0), ("v1.2.4", "# flotte 1.2.3\n", 1), ("1.2.3", "", 1),
                                  ("v1.2.3-alpha.1", "", 1), ("v1.2.3", draft, 1), ("v1.2.3", "still in\npreparation", 1),
                                  ("v1.2.3", None, 1), ("v1.2.4", draft, 2)):
            with self.subTest(ref=ref, notes=notes):
                self.assertEqual(len(tag_problems("tag", ref, "1.2.3", notes)), least)
        row = "| See | [release-notes/{}.md](release-notes/{}.md) (from 1); in preparation: [release-notes/{}.md](release-notes/{}.md) |"
        self.assertEqual(len(tag_problems("tag", "v1.2.3", "1.2.3", "", row.format(*["1.2.2"] * 2, *["1.2.3"] * 2))), 1)
        self.assertEqual(tag_problems("tag", "v1.2.3", "1.2.3", "", row.format(*["1.2.3"] * 2, *["1.2.4"] * 2)), [])
        self.assertEqual(tag_problems("branch", "main", "1.2.3", draft, row.format(*["1.2.3"] * 4)), [])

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
