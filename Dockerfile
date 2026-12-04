# SPDX-License-Identifier: Apache-2.0
# fleetd: web view and confirmed input for tmux sessions it owns.
FROM debian:trixie-slim AS base
RUN apt-get update \
 && apt-get install -y --no-install-recommends tmux python3 ca-certificates locales-all \
 && rm -rf /var/lib/apt/lists/*
ENV LANG=C.UTF-8 PYTHONPATH=/opt/fleet PYTHONDONTWRITEBYTECODE=1
WORKDIR /opt/fleet
COPY fleet ./fleet
COPY static ./static
COPY LICENSE ./LICENSE

FROM base AS test
COPY tests ./tests
RUN useradd -m -u 10010 tester
USER tester
RUN python3 -m unittest -v tests.test_fleet && touch /tmp/tests-passed

FROM base AS runtime
# Depends on the test stage, so a plain build runs the tests too.
COPY --from=test /tmp/tests-passed /opt/fleet/.tests-passed
# fleet (10010) runs the web service; panehost (10020) runs tmux and the session
# programs in a separate container. They share only group 10030, for the socket.
RUN groupadd -g 10030 fleetshare \
 && useradd -m -u 10010 -s /bin/bash fleet \
 && useradd -M -d /work -u 10020 -g 10030 -s /bin/bash panehost \
 && install -d -o fleet -m 0700 /run/fleet /var/lib/fleet /home/fleet/work \
 && install -d -o panehost -g fleetshare -m 0750 /run/fleet-host \
 && install -d -o panehost -g fleetshare -m 0700 /work
USER fleet
ENV FLEET_HOST=0.0.0.0 FLEET_PORT=8080 FLEET_TMUX_SOCKET=/run/fleet/tmux.sock \
    FLEET_AUDIT=/var/lib/fleet/audit.jsonl FLEET_WORK_DIR=/home/fleet/work \
    FLEET_PASSWORD_FILE=/run/secrets/fleet_password FLEET_STATIC=/opt/fleet/static
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s CMD python3 -c "import os,sys,urllib.request; sys.exit(0 if urllib.request.urlopen('http://127.0.0.1:%s/healthz' % os.environ.get('FLEET_PORT','8080'),timeout=2).status==200 else 1)"
ENTRYPOINT ["python3", "-m", "fleet"]
CMD ["serve"]
