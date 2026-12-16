# SPDX-License-Identifier: Apache-2.0
"""Checks the network of deploy/compose.example.yaml as Compose resolves it.

    docker compose -f deploy/compose.example.yaml config --format json | python3 -I check_config.py

KERNEL_URL and KERNEL_HOST are read from the environment. The pane host must lie in one
network only, an internal one, shared with nothing but the relay; the relay must carry the
kernel's host name there and be pinned by digest; the enrolment tool and the registration
helper must find the kernel's address in the pane host's environment.
"""

import json
import os
import sys


def main() -> int:
    cfg = json.load(sys.stdin)
    services, networks = cfg["services"], cfg.get("networks") or {}
    kernel_url, kernel_host = os.environ["KERNEL_URL"], os.environ["KERNEL_HOST"]
    problems = []

    def need(ok: bool, what: str) -> None:
        print(("ok      " if ok else "PROBLEM ") + what)
        if not ok:
            problems.append(what)

    ph = services["panehost"]
    need("network_mode" not in ph, "the pane host has no network_mode (none would cut it off from the kernel)")
    ph_nets = sorted((ph.get("networks") or {}).keys())
    need(len(ph_nets) == 1, f"the pane host is in exactly one network ({ph_nets})")
    net = ph_nets[0] if ph_nets else ""
    need(bool(networks.get(net, {}).get("internal")), f"its network {net!r} is internal")
    opts = networks.get(net, {}).get("driver_opts") or {}
    need(opts.get("com.docker.network.bridge.inhibit_ipv4") == "true",
         "the host has no address on that bridge (inhibit_ipv4), so the gateway leads nowhere")
    need(not ph.get("ports"), "the pane host publishes no port")
    env = ph.get("environment") or {}
    need(env.get("I3CM_FLOTTE_KERNEL") == kernel_url,
         "I3CM_FLOTTE_KERNEL in the pane host's environment is the kernel's address")
    need(kernel_host in kernel_url, "KERNEL_HOST is the host of KERNEL_URL")
    sharing = sorted(n for n, s in services.items() if net in (s.get("networks") or {}) and n != "panehost")
    need(sharing == ["relay"], f"only the relay shares the pane host's network ({sharing})")
    relay = services.get("relay", {})
    aliases = ((relay.get("networks") or {}).get(net) or {}).get("aliases") or []
    need(kernel_host in aliases, f"the relay answers to the kernel's host name there ({aliases})")
    need("@sha256:" in relay.get("image", ""), "the relay's image is pinned by digest")
    need(relay.get("read_only") is True and relay.get("cap_drop") == ["ALL"],
         "the relay runs read-only without capabilities")
    need(not relay.get("ports"), "the relay publishes no port")
    need(len(relay.get("networks") or {}) == 2, "the relay is in the pane host's network and one other")
    print(f"{len(problems)} problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
