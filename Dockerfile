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

FROM base AS test
COPY tests ./tests
RUN useradd -m -u 10010 tester
USER tester
RUN python3 -m unittest -v tests.test_fleet

FROM base AS runtime
RUN useradd -m -u 10010 -s /bin/bash fleet \
 && install -d -o fleet -m 0700 /run/fleet /var/lib/fleet /home/fleet/work
USER fleet
ENV FLEET_HOST=0.0.0.0 FLEET_PORT=8080 FLEET_TMUX_SOCKET=/run/fleet/tmux.sock \
    FLEET_AUDIT=/var/lib/fleet/audit.jsonl FLEET_WORK_DIR=/home/fleet/work \
    FLEET_PASSWORD_FILE=/run/secrets/fleet_password FLEET_STATIC=/opt/fleet/static
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s CMD python3 -c "import urllib.request,sys; sys.exit(0 if urllib.request.urlopen('http://127.0.0.1:8080/healthz',timeout=2).status==200 else 1)"
ENTRYPOINT ["python3", "-m", "fleet"]
CMD ["serve"]
