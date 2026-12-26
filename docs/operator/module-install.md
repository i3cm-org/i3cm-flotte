# Installing the module `flotte`

This page is for the operator of the i3cm kernel: what to check before a package of the module
`flotte` is installed, what the kernel refuses by itself, and the way back. How the kernel
installs packages, and whom it trusts, is in the kernel's own operator guide.

flotte 0.9.0 needs **kernel 0.13.0-beta.1 or later** with the features `module-transactions`,
`pane-typed` and `blockers`. The package says so (`minKernel`, `kernelFeatures`), and the kernel checks it before
it writes anything.

**Upgrade from flotte 0.8.4 only, and the kernel first:** flotte 0.8.4 on the older kernel, then kernel 0.13.0-beta.1, then flotte 0.9.0. An older flotte goes to
0.8.4 first ([the way](../release-notes/0.9.0.md#upgrade)).

**Coming from flotte 0.4,** take kernel 0.13.0-alpha.4 first, then flotte 0.8.4, then kernel 0.13.0-beta.1, and flotte 0.9.0 last. On kernel 0.13.0-beta.1 the
upgrade from 0.4 fails ([why, and what to do then](../release-notes/0.8.4.md#from-04-on-kernel-0130-beta1)).

| Kernel | What `module install` does with flotte 0.9.0 |
|---|---|
| 0.13.0-beta.1 or later | installs it. A kernel that lacks a feature refuses it: `module.kernel_feature_missing`, with the name of the feature. Code that does not fit the kernel is refused with `module.code_mismatch` |
| 0.13.0-alpha.2 to 0.13.0-alpha.4, and builds before 0.13.0-beta.1 | refuses it: `module.kernel_too_old`. A build before the release still calls itself by the version before, so it is too old even when `features` names all three features |
| 0.12.2 to 0.13.0-alpha.1 | refuses it: `module.bad_part`, "names its smallest kernel version as "0.13.0-beta.1", not as MAJOR.MINOR.PATCH". These kernels cannot read a version with a pre-release; the package is sound, the kernel is too old |
| before 0.12.2 | **checks nothing.** The installation ends with exit status 0, and the kernel does not start any more. Never install it there |

A refused installation changes nothing: the version installed before goes on running.

## Before every installation

1. **Ask the running kernel for its version and features.** `GET /v1/version` needs no token;
   `version` must be 0.13.0-beta.1 or later, and `features` must contain `module-transactions`, `pane-typed` and `blockers`:

   ```sh
   curl -fsS https://i3cm.example.com/v1/version
   ```

2. **Check the package with the image of the kernel you install on**, not with another one:
   `module check` links the module's code against the kernel it runs in. It needs neither the server
   nor the database, no network and no rights (`docker run` takes the same options):

   ```sh
   podman run --rm --network none --read-only --cap-drop=ALL --user 10001:10001 --tmpfs /tmp \
       -v "$PWD:/check:ro" ghcr.io/i3cm-org/i3cm-kernel:<version> \
       module check /check/flotte-0.9.0.tar.gz /check/tasks-<version>.tar.gz
   ```

   | Answer | Meaning |
   |---|---|
   | exit status 0, `"ok": true` | the kernel can run the module's code |
   | exit status 1, an error for `flotte` with `module.bad_part`, `module.kernel_too_old`, `module.kernel_feature_missing` or `module.code_mismatch` | this kernel cannot run the module and refuses to install it: upgrade the kernel first |
   | exit status 1, `path.unknown_attribute` | the `tasks` package is missing from the call, or too old. Says nothing about the kernel |

   - **Always give the `tasks` package that runs on the instance.** Without it the check takes the
     `tasks` bundled with the kernel: 0.8.0-alpha.3 with 0.13.0-beta.1.
   - The files must be readable for everybody.
   - The check looks neither at the signature nor at the database.

3. **Have the package of the version that runs now at hand**, with its signature,
   for example `flotte-0.8.4.tar.gz` and `flotte-0.8.4.tar.gz.sig`. It is the way back.

4. **Install, and restart the kernel at once**, not at some later time. On a new instance of kernel 0.13.0-beta.1 start the kernel once before you install
   flotte: only then does it know the `tasks` it brings. Before that it refuses the package with `profile.unknown_type`, naming `tasks:Task`.

   ```sh
   i3cm-server module install flotte-0.9.0.tar.gz
   ```

   **When you change from unsigned to signed packages,** install `tasks` anew from its signed package too.
   Once the kernel no longer allows unsigned packages, an unsigned `tasks` stays out (`module.untrusted`), and
   flotte with it, because it requires `tasks`.

## When the module is not loaded

Whoever goes back to an older kernel leaves flotte 0.9.0 in the modules directory. A kernel from
0.12.2 on then starts without the module, and without any module that requires it. The log says so,
and `GET /v1/modules` lists it with `"loaded": false` and a `loadError`:

| Kernel | `loadError` |
|---|---|
| 0.12.2 to 0.13.0-alpha.1 | `module.bad_part` |
| 0.13.0-alpha.2 to 0.13.0-alpha.4 | `module.kernel_too_old` |
| 0.13.0-beta.1 or later | `module.kernel_feature_missing` when it lacks a feature, `module.code_mismatch` when the code does not fit |

The data stay. Go back to the newer kernel, or install a version of the module made for this one, and
restart the kernel.

**Back to kernel 0.13.0-alpha.1:** the kernel starts, and flotte 0.9.0 is not loaded
(`module.bad_part`). flotte 0.7.0 can be installed there again, in the running server's container:

```sh
i3cm-server module install flotte-0.7.0.tar.gz
```

After a restart of the kernel flotte 0.7.0 runs with the data of before. The kernel's log says that the
version recorded for the module, 0.9.0, is newer than the one installed, and it runs no lifecycle hook.
That is expected. This way back was not tried from this version.

A kernel before 0.12.2 does not start. The last line of its output names the module and what the
kernel lacks:

```text
Error: internal: module code does not fit the kernel: component imports instance `i3cm:module/host@0.13.0`, but a matching implementation was not found in the linker {"module": String("flotte")}
```

**The way back:** install a version made for that kernel, then start the kernel again. The server's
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
