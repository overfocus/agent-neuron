#!/bin/sh
# A machine for one run, at Fly.io. The engine calls this with start, through and stop, as it calls docker.sh.
# It needs `fly` and node here, and in ~/.fly-trial (or FLY_TRIAL): `app`, the name of an app, and `token`, a key for that app alone.
set -eu

if [ "$1" = boot ]; then
    # On the machine, as its one program. `--rm` deletes the machine when this ends: at its time, whoever is left.
    life=$((NEURON_MACHINE_UNTIL - $(date +%s)))
    (apk add -q curl && curl -fsSL https://github.com/overfocus/agent-neuron/releases/latest/download/install.sh | BIN=/usr/local/bin sh) &
    exec sleep "$life"
fi

mine=${FLY_TRIAL:-$HOME/.fly-trial}
FLY_APP=$(cat "$mine/app")
FLY_API_TOKEN=$(cat "$mine/token")
FLY_SEND_METRICS=0 FLY_NO_UPDATE_CHECK=1
export FLY_APP FLY_API_TOKEN FLY_SEND_METRICS FLY_NO_UPDATE_CHECK
name=$NEURON_MACHINE

# The ids of the machines with this name that are not gone. It fails if Fly did not answer.
ids() {
    all=$(fly machine list --json) || return 1
    printf '%s' "$all" | node -e '
      const all = JSON.parse(require("fs").readFileSync(0, "utf8"));
      for (const m of all) if (m.name === process.argv[1] && m.state !== "destroyed") console.log(m.id);' "$name"
}

case $1 in
start)
    fly machine run alpine:3 sh /fly.sh boot --name "$name" --rm --restart no --vm-size shared-cpu-1x --vm-memory 256 \
        -e "NEURON_MACHINE_UNTIL=$NEURON_MACHINE_UNTIL" --file-local "/fly.sh=fly.sh" --file-local "/work/check.sh=check.sh" \
        --file-local "/work/project/sample.txt=project/sample.txt" --file-local "/work/project/size.sh=project/size.sh" \
        --file-local "/work/project/size-mac.sh=project/size-mac.sh" >&2
    id=$(ids)
    [ -n "$id" ] && echo "$id"
    ;;
through)
    exec fly ssh console -q --pty=false --machine "$NEURON_MACHINE_AT" -C "sh -c 'cd /work && exec neuron-engine peer --stdio'"
    ;;
stop)
    for id in $(ids); do fly machine destroy --force "$id" >&2 || true; done
    # Done only if Fly says that there is no such machine.
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        left=$(ids) || exit 1
        [ -n "$left" ] || exit 0
        sleep 2
    done
    exit 1
    ;;
esac
