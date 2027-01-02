#!/bin/sh
# A machine for one run: a container that is made for it, and removed after it.
# The engine calls this with start, through and stop, and says in NEURON_MACHINE what to call the machine.
set -eu
name=$NEURON_MACHINE

case $1 in
start)
    # It lives as long as its `sleep`, and `--rm` removes it then: it goes at its time also when nobody is left to stop it.
    docker run -d --rm --name "$name" alpine:3 sleep $((NEURON_MACHINE_UNTIL - $(date +%s))) >/dev/null
    docker cp -q . "$name:/work"
    # What `scripts/release.sh` built, if it did; else the latest release.
    from=https://github.com/overfocus/agent-neuron/releases/latest/download
    if [ -f ../../rust-engine/target/dist/install.sh ]; then
        docker cp -q ../../rust-engine/target/dist "$name:/dist"
        from=file:///dist
    fi
    docker exec -e BIN=/usr/local/bin -e "FROM=$from" "$name" sh -ec \
        'apk add -q curl; curl -fsSL "$FROM/install.sh" -o /tmp/install.sh; sh /tmp/install.sh 2>/dev/null' >&2
    ;;
through)
    exec docker exec -i -w /work "$name" neuron-engine peer --stdio
    ;;
stop)
    docker rm -f "$name" >/dev/null 2>&1 || true
    # Done only if Docker says that there is no such container. One that was never made is fine, and no answer is not.
    left=$(docker ps -aq --filter "name=^$name\$")
    [ -z "$left" ]
    ;;
esac
