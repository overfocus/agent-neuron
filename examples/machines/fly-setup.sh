#!/bin/sh
# Run this yourself, in a terminal. It makes an empty app at Fly and a key that works for that app alone, for 24 hours.
# The key goes into ~/.fly-trial/token, which only you can read. Nothing here starts a machine.
set -eu
umask 077
d=$HOME/.fly-trial
mkdir -p "$d"
[ ! -e "$d/app" ] || { echo "$d/app is there already" >&2; exit 1; }
fly auth login
app=neuron-trial-$(openssl rand -hex 4)
fly apps create "$app"
echo "$app" >"$d/app"
fly tokens create deploy -a "$app" --expiry 24h --name "agent-neuron trial" >"$d/token"
fly auth logout # the trial uses the small key, and not your whole account
echo "Ready: the app $app, with a key for 24 hours."
