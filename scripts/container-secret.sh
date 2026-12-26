#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
mkdir -p secrets
chmod 700 secrets
# noclobber prevents replacing an existing credential, including on reruns.
set -C
openssl rand -hex 32 > secrets/gateway-token.txt
# Compose file secrets are bind mounts; UID 65532 must read the mounted file.
# The host directory stays private, preventing other host users from reaching it.
chmod 444 secrets/gateway-token.txt
printf '%s\n' 'Created secrets/gateway-token.txt. Keep it private; use its value to connect the web UI.'
