# Installing the module `flotte`

This page is for the operator of the i3cm kernel: what to check before a package of the module
`flotte` is installed, and the way back when the kernel does not start any more. How the kernel
installs packages, and whom it trusts, is in the kernel's own operator guide.

> **A kernel that cannot run the module's code does not start.** The installation does not notice:
> `i3cm-server module install` ends with exit status 0 and prints no warning. The version installed
> before goes on running, while `GET /v1/modules` already names the new one. The new code is loaded
> at the next start, whenever that is; the kernel then ends with exit status 1, and every module of
> the instance is gone with it.

flotte 0.8.0 needs kernel 0.13.0 with the features `module-transactions` and `pane-typed`. The kernel
**v0.13.0-alpha.1 does not have them, and `minKernel` does not stop you**: it says `0.13.0`, and
v0.13.0-alpha.1 passes as that. Do not install flotte 0.8.0 there. The first tag with both,
v0.13.0-alpha.2, follows.

- Without `module-transactions` the kernel does not start any more.
- Without `pane-typed` it starts, but nobody can type into a pane that has had a job
  ([who sees and types](../tenant-admin/module.md#who-sees-and-types-into-a-pane)). **Only the list of
  features shows that; `module check` does not.** Trying it out proves nothing either: in a fresh
  session the first input still goes through on an old kernel, and only the next one is refused.

## Before every installation

1. **Ask the running kernel for its features.** `GET /v1/version` needs no token; `features` must
   contain `module-transactions` and `pane-typed`:

   ```sh
   curl -fsS https://i3cm.example.com/v1/version
   ```

2. **Check the package with the image of the kernel you install on**, not with another one:
   `module check` links the module's code against the kernel it runs in. It needs neither the server
   nor the database, no network and no rights (`docker run` takes the same options):

   ```sh
   podman run --rm --network none --read-only --cap-drop=ALL --user 10001:10001 --tmpfs /tmp \
       -v "$PWD:/check:ro" ghcr.io/i3cm-org/i3cm-kernel:<version> \
       module check /check/flotte-0.8.0.tar.gz /check/tasks-<version>.tar.gz
   ```

   | Answer | Meaning |
   |---|---|
   | exit status 0, `"ok": true` | the kernel can run the module's code |
   | exit status 1, an error for `flotte` with `module code does not fit the kernel: …` | do not install: the kernel would not start any more (the kernel's own help says only that it would refuse the module or leave it out) |
   | exit status 1, `path.unknown_attribute` | the `tasks` package is missing from the call, or too old. Says nothing about the kernel |

   - **Always give the `tasks` package that runs on the instance.** Without it the check takes the
     `tasks` 0.6.0 bundled with the kernel and fails on every kernel.
   - The files must be readable for everybody.
   - The version in the report does not tell the states of kernel 0.13.0 apart. What counts is the
     result, and the features in `GET /v1/version`.
   - The check looks neither at the signature nor at the database.

3. **Have the package of the version that runs now at hand**, with its signature:
   `flotte-0.7.0.tar.gz` and `flotte-0.7.0.tar.gz.sig`. It is the way back.

4. **Install, and restart the kernel at once**, not at some later time:

   ```sh
   i3cm-server module install flotte-0.8.0.tar.gz
   ```

## The kernel does not start any more

The last line of its output names the module and what the kernel lacks. For flotte 0.8.0 on
v0.13.0-alpha.1:

```text
Error: internal: module code does not fit the kernel: component imports instance `i3cm:module/host@0.13.0`, but a matching implementation was not found in the linker {"module": String("flotte")}
```

**The way back:** install the version that ran before, then start the kernel again. The server's
container does not stay up, so `exec` into it does not work: use a **one-shot container with the same
modules directory and the same database**. With the kernel's compose file:

```sh
docker compose -f deploy/compose.yaml stop server
docker compose -f deploy/compose.yaml run --rm -v /path/to/packages:/packages:ro server \
    module install /packages/flotte-0.7.0.tar.gz
docker compose -f deploy/compose.yaml up -d server
```

- `/path/to/packages` is the directory with the old package and its `.sig`. Both must be readable for
  the container's user.
- Give the same `-p <project>`, if you started with one, and the same `-f` files as for the instance.
  Otherwise compose mounts other volumes, and the installation goes to the wrong place.
- The image's entrypoint is the server program, so `run` takes its arguments only.
- Without compose, start the same image once with the volumes, the environment and the network of the
  server's container, and with these arguments.
