# i3cm-flotte

Due to limitations in my Claude plan, work on the next milestone is paused: this repo contains the current implementation plus the spec and decisions for the next milestone; its implementation will be delivered soon.

**i3cm brings agentic work to systems of record.** AI agents are fast, flexible and productive. Business software has to be traceable, true to its data and reliable. i3cm joins the two. Every change is a transaction and creates a new version, nothing is overwritten, and every state can be traced and restored. That makes it safe to let agents work directly on the data a business depends on. The same base scales from one person's knowledge store to replacing an ERP.

**Agents work the way they already do.** Today's agents are at home with Unix tools and file systems: `ls`, `cat`, `grep`, `find`, editors and pipes. i3cm meets them there instead of inventing a protocol of their own. The data appears as a file system, and Unix tools read and write it, with the same rights and the same versioning as the API. Agents need no adapter and no training on a new interface, so they work at full speed; our current tests confirm this.

**From notes to an application — if you want one.** Agents like to work in plain Markdown files: notes, decisions, task lists. In i3cm such a working folder is data from the first line — every file is an object with a type and a history — and it can stay that way: flexible, changed by agents and people as the work requires. When a way of working has proven itself, it can be turned into an application with rights, checks and a user interface, while the files remain the same objects. An existing wiki is brought in with one tool, and a mere pile of documents is first turned into such a wiki the way agents already do well.

**Quickstart.** One command starts i3cm on your machine: `podman run --rm -it -v $XDG_RUNTIME_DIR/podman/podman.sock:/run/podman.sock ghcr.io/i3cm-org/i3cm-start:<version> up single`. Details, Docker, macOS and Windows, and the start prompts for agents are in [i3cm-start](https://github.com/i3cm-org/i3cm-start) ([start prompts](https://github.com/i3cm-org/i3cm-start/tree/main/prompts)).

**Under heavy development.** i3cm is young and moves fast. Interfaces, data formats and module contracts are not stable yet, and by design they will change until 1.0. Pin exact versions and expect breaking changes.

**Built with agentic software engineering.** Agents write most of the code, tests and documentation. People set the direction, make the decisions and are responsible for the result. Agents built on other models than the one that wrote a change review it, and every design decision is recorded.

**Free as a base, open for business.** We believe that base software like this should be free: it opens up many possibilities and leaves users in control of their own systems. That is why i3cm is open source under Apache-2.0. We invite everyone to contribute general-purpose modules as open source too, and we also want specialised software on top of i3cm to be offered under commercial licenses. Apache-2.0 allows both, and its explicit patent grant protects everyone who uses or contributes to i3cm.

**Contributions welcome.** Ideas, questions, bug reports and code are all welcome. Topics where help is especially wanted are collected in the [Discussions](https://github.com/i3cm-org/i3cm-base/discussions). The [documentation](https://github.com/i3cm-org/i3cm-base/tree/main/docs) explains the concepts.

**This repository** is the `flotte` module of [i3cm](https://github.com/i3cm-org/i3cm-base). Modules bring the business functions, such as tasks, documents and mail. The kernel provides objects, versions, rights and the interfaces for people and agents.

## fleetd

`fleetd` 0.3.0 is a small web service for watching and steering command-line
programs — typically AI coding agents — that run in tmux sessions. It shows
every session it owns in a browser, flags sessions that appear to wait at a
trust or sign-in prompt, and lets one signed-in person send input to a pane
after an explicit preview and confirmation. Every input is written to an audit
log.

It has two parts:

- The **web service** (`python3 -m fleet serve`) holds the sign-in, the audit
  log and the password hash, and serves the browser.
- A **pane host** (`python3 -m fleet pane-host`) owns one tmux server of its
  own and the programs in its sessions. One web service serves any number of
  pane hosts; the example compose file runs two, in containers without
  network. Without pane hosts, the web service runs tmux itself.

Python 3.9 or later (tested with 3.13, the version in the image), standard library only; the only runtime dependency is
`tmux`. Sessions start only from a fixed list of built-in profiles, and there
is a single user. The built-in sign-in, storage and web interface are
transitional: `fleetd` is being turned into a module of i3cm, which will
provide sign-in, rights, audit and the user interface (planned).

### Quick start

```sh
umask 077
mkdir -p .run
python3 -m fleet hash-password > .run/password      # prompts for the password
python3 -m fleet serve \
  --socket "$PWD/.run/tmux.sock" \
  --password-file .run/password \
  --audit .run/audit.jsonl
```

Open `http://127.0.0.1:18820/` and sign in as `admin`. This runs the session
programs under your own account. For containers with separate pane hosts:

```sh
docker build -t fleetd:0.3.0 .                       # runs the tests, then builds the image
docker compose -f deploy/compose.yaml up -d          # after deploy/.env and deploy/secrets/fleet_password
```

### Documentation

| You want to | Read |
|---|---|
| Find your way around | [docs/README.md](docs/README.md) |
| Understand the parts and what is planned | [docs/architecture.md](docs/architecture.md), [docs/decisions/](docs/decisions/README.md) |
| Install, configure, upgrade from 0.2 | [docs/operator/README.md](docs/operator/README.md), [docs/operator/configuration.md](docs/operator/configuration.md) |
| Know the threat model and residual risks | [docs/operator/security.md](docs/operator/security.md) |
| Set up users, profiles and input approval | [docs/tenant-admin/README.md](docs/tenant-admin/README.md) |
| Call the HTTP API | [docs/developer/README.md](docs/developer/README.md), [docs/developer/api.md](docs/developer/api.md) |
| Run or integrate the module's pane host or drone (in development) | [docs/operator/panehost.md](docs/operator/panehost.md), [docs/operator/drone.md](docs/operator/drone.md), [docs/developer/panehost-api.md](docs/developer/panehost-api.md) |

## The module `flotte` (0.8.4, before 1.0)

The module needs kernel 0.13.0-alpha.2 or later with the features
`module-transactions` and `pane-typed`; an older kernel refuses to install it, see
[docs/operator/module-install.md](docs/operator/module-install.md). For the tag v0.13.0-alpha.2 no
image was published, so install v0.13.0-alpha.3 or later. It also needs the module
`tasks` 0.7.0-alpha.11 or newer. Its tests
run against a kernel mock; the checks of 0.5.0 have also run against a real kernel 0.12.8, and 0.8.3 was
tested on a real kernel v0.13.0-alpha.4: what exactly, and what not, is in its
release notes ([list of all release notes](docs/README.md)). This tree is version 0.8.4,
not tested on a real kernel yet; see
[docs/release-notes/0.8.4.md](docs/release-notes/0.8.4.md).

- **Pane host:** `i3cm-flotte-panehost` in `panehost/` runs one tmux server
  per agent, starts sessions only from fixed profiles and types into a pane
  only if the caller names the exact pane it saw. Black-box tests in
  `tests/protocol/` specify its protocol; `image/Dockerfile.test` runs them
  and builds the test image.
- **Module:** types, operations, profiles and pages in `i3cm/` and `ops/`
  ([docs/developer/module.md](docs/developer/module.md),
  [docs/tenant-admin/module.md](docs/tenant-admin/module.md)).
- **Fleet drone:** `i3cm-flotte-drone` in `drone/` carries jobs from the
  kernel to the pane host and reports states
  ([docs/operator/drone.md](docs/operator/drone.md)).

See also [docs/developer/panehost-api.md](docs/developer/panehost-api.md) and
[docs/operator/panehost.md](docs/operator/panehost.md).

## License

Apache-2.0; see [LICENSE](LICENSE). Source files carry
`SPDX-License-Identifier: Apache-2.0`. The vendored xterm.js in
`static/vendor/xterm/` keeps its MIT license; see `static/vendor/xterm/LICENSE`.
