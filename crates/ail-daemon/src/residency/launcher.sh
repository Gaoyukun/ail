#!/bin/sh
set -u

if [ "$#" -ne 1 ]; then
    echo "usage: /bin/sh @ROLE@-launcher.sh <instance>" >&2
    exit 2
fi
INSTANCE="$1"
DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 1
BIN="$DIR/bin/ail"
LOG="$DIR/logs/launcher.log"
PID_FILE="$DIR/launcher.pid"
mkdir -p "$DIR/logs" || exit 1

log() {
    printf '%s launcher=%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$$" "$1" >> "$LOG"
}

uptime_s() {
    read -r up _ < /proc/uptime
    printf '%s' "${up%%.*}"
}

running() {
    state=$(sed -n 's/^.*) \(.\).*$/\1/p' "/proc/$1/stat" 2>/dev/null)
    [ -n "$state" ] && [ "$state" != Z ]
}

exec 9>"$DIR/launcher.lock"
if ! flock -n 9; then
    log "refused: $DIR/launcher.lock is held by another launcher"
    echo "@ROLE@ launcher refused: $DIR/launcher.lock is held by another launcher" >&2
    exit 1
fi
printf '%s\n' "$$" > "$PID_FILE"
log "launcher started dir=$DIR instance=$INSTANCE"

CHILD=""
SLEEPER=""

stop_child() {
    kill -TERM "-$CHILD" 2>/dev/null
    i=0
    while running "$CHILD" && [ "$i" -lt 100 ]; do
        sleep 0.1
        i=$((i + 1))
    done
    kill -KILL "-$CHILD" 2>/dev/null
    wait "$CHILD" 2>/dev/null
    i=0
    while kill -0 "-$CHILD" 2>/dev/null && [ "$i" -lt 20 ]; do
        sleep 0.1
        i=$((i + 1))
    done
    if kill -0 "-$CHILD" 2>/dev/null; then
        log "process group $CHILD of @ROLE@ still has processes 2s after SIGKILL"
    fi
}

on_signal() {
    trap '' TERM INT HUP
    log "stopping on signal; @ROLE@ pid=${CHILD:-none}"
    if [ -n "$SLEEPER" ]; then
        kill "$SLEEPER" 2>/dev/null
    fi
    if [ -n "$CHILD" ]; then
        stop_child
    fi
    rm -f "$PID_FILE"
    exit 0
}
trap on_signal TERM INT HUP
@SWITCH_BEGIN@

export @LAUNCHER_ENV@=1
PREV="$BIN.prev"
STAGED="$BIN.staged"
FAILED="$BIN.failed"
PLAN="$DIR/switch/plan"
TRIAL="$DIR/switch/trial"
ACK="$DIR/switch/ack"
RESULT="$DIR/switch/result"
ROLLED_BACK="$DIR/switch/rolled_back_ids"
REASON=""

die() {
    log "launcher failed: $1"
    echo "@ROLE@ launcher failed: $1" >&2
    rm -f "$PID_FILE"
    exit 1
}

uptime_cs() {
    read -r up _ < /proc/uptime
    fraction=${up#*.}
    printf '%s' "$((${up%%.*} * 100 + ${fraction#0}))"
}

value() {
    sed -n "s/^$2=//p" "$1"
}

write_values() {
    target="$1"
    shift
    printf '%s\n' "$@" > "$target.tmp" && mv -f "$target.tmp" "$target"
}

acked() {
    if [ -f "$ACK" ] && [ "$(value "$ACK" switch_id)" = "$1" ]; then
        value "$ACK" status
    fi
}

rolled_back() {
    id=$(value "$1" switch_id)
    to=$(value "$1" to_version)
    printf '%s\n' "$id" >> "$ROLLED_BACK" || die "cannot append to $ROLLED_BACK"
    write_values "$RESULT" "switch_id=$id" "to_version=$to" "reason=$2" || die "cannot write $RESULT"
    rm -f "$PLAN" "$TRIAL" "$ACK" "$STAGED" || die "cannot clear the switch records in $DIR/switch"
    log "switch $id to $to rolled back: $2"
}

restore() {
    if [ ! -e "$PREV" ]; then
        log "bin/ail.prev is missing; bin/ail stays as the previous build"
        return
    fi
    if [ -e "$BIN" ]; then
        mv -f "$BIN" "$FAILED" || die "cannot move $BIN to $FAILED"
    fi
    mv -f "$PREV" "$BIN" || die "cannot move $PREV to $BIN"
    rm -f "$FAILED" || die "cannot remove $FAILED"
    log "restored bin/ail from bin/ail.prev; the new build is removed"
}

swap() {
    id=$(value "$PLAN" switch_id)
    if [ ! -f "$STAGED" ]; then
        rolled_back "$PLAN" "staged_missing: $STAGED does not exist"
        return
    fi
    mv -f "$BIN" "$PREV" || die "cannot move $BIN to $PREV"
    mv -f "$STAGED" "$BIN" || die "cannot move $STAGED to $BIN"
    rm -f "$ACK" || die "cannot remove $ACK"
    mv -f "$PLAN" "$TRIAL" || die "cannot move $PLAN to $TRIAL"
    log "switch $id: swapped bin/ail from $(value "$TRIAL" from_version) to $(value "$TRIAL" to_version); bin/ail.prev keeps the previous build"
}

watch_trial() {
    id=$(value "$TRIAL" switch_id)
    limit=$(value "$TRIAL" timeout_s)
    case "$limit" in
        '' | *[!0-9]*) die "$TRIAL has no whole-second timeout_s: '$limit'" ;;
    esac
    deadline=$(($(uptime_cs) + limit * 100))
    while :; do
        alive=1
        running "$CHILD" || alive=0
        case "$(acked "$id")" in
            committed)
                rm -f "$TRIAL" "$ACK" || die "cannot remove $TRIAL and $ACK"
                log "switch $id committed by @ROLE@ pid=$CHILD"
                return 0
                ;;
            rejected)
                REASON="handshake_rejected: $(value "$ACK" reason)"
                break
                ;;
        esac
        if [ "$alive" -eq 0 ]; then
            wait "$CHILD"
            REASON="startup_crash: exit code $?"
            break
        fi
        if [ "$(uptime_cs)" -ge "$deadline" ]; then
            REASON="handshake_timeout: no handshake within ${limit}s"
            break
        fi
        sleep 0.2
    done
    log "switch $id failed: $REASON; stopping @ROLE@ pid=$CHILD and its process group"
    stop_child
    CHILD=""
    return 1
}

if [ ! -e "$BIN" ] && [ -e "$PREV" ]; then
    mv -f "$PREV" "$BIN" || die "cannot move $PREV to $BIN"
    log "bin/ail was missing; restored it from bin/ail.prev"
fi
if [ -f "$TRIAL" ]; then
    if [ "$(acked "$(value "$TRIAL" switch_id)")" = committed ]; then
        log "switch $(value "$TRIAL" switch_id) was committed before the launcher restarted"
        rm -f "$TRIAL" "$ACK" || die "cannot remove $TRIAL and $ACK"
    else
        restore
        rolled_back "$TRIAL" "launcher_restarted_during_trial"
    fi
fi
if [ -f "$PLAN" ]; then
    rolled_back "$PLAN" "launcher_restarted_before_swap"
fi
@SWITCH_END@

BACKOFF=2
while :; do
    STARTED=$(uptime_s)
    setsid -w "$BIN" @ROLE@ run @DIR_OPTION@ "$DIR" --instance "$INSTANCE" 9>&- &
    CHILD=$!
    log "started @ROLE@ pid=$CHILD"
@SWITCH_BEGIN@
    if [ -f "$TRIAL" ] && ! watch_trial; then
        restore
        rolled_back "$TRIAL" "$REASON"
        log "restarting @ROLE@ now"
        continue
    fi
@SWITCH_END@
    wait "$CHILD"
    CODE=$?
    RAN=$(($(uptime_s) - STARTED))
    log "@ROLE@ pid=$CHILD exited code=$CODE after ${RAN}s"
    CHILD=""
@SWITCH_BEGIN@
    if [ "$CODE" -eq @SWITCH_EXIT@ ] && [ -f "$PLAN" ]; then
        swap
        continue
    fi
@SWITCH_END@
    if [ "$CODE" -eq 0 ]; then
        log "@ROLE@ exited 0; launcher exits 0"
        rm -f "$PID_FILE"
        exit 0
    fi
    if [ "$RAN" -ge 15 ]; then
        BACKOFF=2
    fi
    log "restarting @ROLE@ in ${BACKOFF}s"
    sleep "$BACKOFF" &
    SLEEPER=$!
    wait "$SLEEPER"
    SLEEPER=""
    BACKOFF=$((BACKOFF * 2))
    if [ "$BACKOFF" -gt 30 ]; then
        BACKOFF=30
    fi
done
