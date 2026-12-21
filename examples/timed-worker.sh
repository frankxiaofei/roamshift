#!/bin/sh
# One immutable, read-only task per container. Only PID 1 releases an old claim.
set -eu
cd /tmp
if [ -f result ]; then
    echo "recovered $(cat result)"
    exit 0
fi
rm -f result.tmp
if [ -d claim ]; then rmdir claim; fi
echo "waiting $DUE $(date +%s)"
while [ "$(date +%s)" -lt "$DUE" ]; do sleep 0.2; done

claim_and_run() {
    if ! mkdir claim 2>/dev/null; then
        echo "skipped $1"
        return
    fi
    start=$(date +%s)
    echo "claimed $1 $start"
    sha256sum -c checksum
    counts=$(wc -lc < input)
    set -- $counts
    echo "$start $1 $2" >result.tmp
    mv result.tmp result
    echo "completed $(cat result)"
}

claim_and_run a &
first=$!
claim_and_run b &
second=$!
wait "$first"
wait "$second"
test -s result
