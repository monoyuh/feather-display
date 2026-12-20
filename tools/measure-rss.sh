#!/usr/bin/env bash
set -Eeuo pipefail

readonly WIDTH=1920
readonly HEIGHT=1080
readonly SURFACE_COUNT=5
readonly RSS_LIMIT_BYTES=75000000
readonly SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"
readonly SOCKET_DIR="$(dirname -- "$REPO_ROOT")"
readonly BIN="$REPO_ROOT/target/release/feather"

run_id="$$-$RANDOM"
while :; do
    prefix="$SCRIPT_DIR/.measure-rss-$run_id"
    socket_path="$SOCKET_DIR/.f-$run_id.sock"
    fifo_path="$prefix.fifo"
    rgba_path="$prefix.rgba"
    server_log="$prefix.server.log"
    client_log="$prefix.client.log"
    if [[ ! -e "$socket_path" && ! -e "$fifo_path" && ! -e "$rgba_path" && ! -e "$server_log" && ! -e "$client_log" ]]; then
        break
    fi
    run_id="$$-$RANDOM"
done

server_pid=
client_pid=
client_fd=
cleanup() {
    local status=$?
    trap - EXIT INT TERM
    if [[ -n "$client_fd" ]]; then
        exec {client_fd}>&- || true
    fi
    if [[ -n "$client_pid" ]] && kill -0 "$client_pid" 2>/dev/null; then
        kill -TERM "$client_pid" 2>/dev/null || true
    fi
    if [[ -n "$server_pid" ]] && kill -0 "$server_pid" 2>/dev/null; then
        kill -TERM "$server_pid" 2>/dev/null || true
    fi
    if [[ -n "$client_pid" ]]; then
        wait "$client_pid" 2>/dev/null || true
    fi
    if [[ -n "$server_pid" ]]; then
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -f -- "$socket_path" "$fifo_path" "$rgba_path" "$server_log" "$client_log"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cd "$REPO_ROOT"
printf 'Building Feather in release mode...\n'
cargo build --release --bin feather

if [[ ! -x "$BIN" ]]; then
    printf 'FAIL: release binary was not produced at %s\n' "$BIN" >&2
    exit 1
fi
help_output=$("$BIN" --help 2>&1) || {
    printf 'FAIL: could not inspect Feather CLI help.\n' >&2
    exit 1
}
if [[ "$help_output" != *--serve-headless* || "$help_output" != *--client-session* ]]; then
    printf 'Headless CLI is not present yet (--serve-headless and --client-session are required).\n' >&2
    exit 2
fi

printf 'Creating %sx%s RGBA test image...\n' "$WIDTH" "$HEIGHT"
dd if=/dev/zero of="$rgba_path" bs=4096 count=2025 2>/dev/null
expected_bytes=$((WIDTH * HEIGHT * 4))
actual_bytes=$(wc -c < "$rgba_path")
if (( actual_bytes != expected_bytes )); then
    printf 'FAIL: RGBA test image is %s bytes; expected %s.\n' "$actual_bytes" "$expected_bytes" >&2
    exit 1
fi
mkfifo -- "$fifo_path"

"$BIN" --serve-headless "$WIDTH" "$HEIGHT" "$socket_path" >"$server_log" 2>&1 &
server_pid=$!
for ((attempt = 0; attempt < 200; attempt++)); do
    if [[ -S "$socket_path" ]]; then
        break
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
        printf 'FAIL: headless server exited before creating its socket.\n' >&2
        cat "$server_log" >&2
        exit 1
    fi
    sleep 0.05
done
if [[ ! -S "$socket_path" ]]; then
    printf 'FAIL: timed out waiting for headless server socket.\n' >&2
    cat "$server_log" >&2
    exit 1
fi

"$BIN" --client-session "$socket_path" <"$fifo_path" >"$client_log" 2>&1 &
client_pid=$!
exec {client_fd}>"$fifo_path"

printf 'Uploading %s distinct fullscreen surfaces (five RGBA buffers plus one frame approach the 48 MiB pixel budget)...\n' "$SURFACE_COUNT"
for ((index = 1; index <= SURFACE_COUNT; index++)); do
    printf 'surface %s 0 0 %s %s %s\n' "$index" "$WIDTH" "$HEIGHT" "$rgba_path" >&"$client_fd"
done

# A successful command line is printed only after every protocol chunk and commit
# for that surface has been acknowledged by the server.
deadline=$((SECONDS + 180))
while :; do
    acknowledged=$(awk '$0 == "request accepted" { count++ } END { print count + 0 }' "$client_log")
    if (( acknowledged >= SURFACE_COUNT )); then
        break
    fi
    if (( SECONDS >= deadline )); then
        printf 'FAIL: timed out waiting for acknowledgements (%s/%s surfaces).\n' "$acknowledged" "$SURFACE_COUNT" >&2
        cat "$client_log" >&2
        exit 1
    fi
    if ! kill -0 "$client_pid" 2>/dev/null; then
        printf 'FAIL: persistent client exited before all uploads were acknowledged.\n' >&2
        cat "$client_log" >&2
        exit 1
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
        printf 'FAIL: headless server exited before all uploads were acknowledged.\n' >&2
        cat "$server_log" >&2
        cat "$client_log" >&2
        exit 1
    fi
    sleep 0.1
done

rss_kib=$(awk '/^VmRSS:/ { print $2; found = 1 } END { if (!found) exit 1 }' "/proc/$server_pid/status") || {
    printf 'FAIL: could not read VmRSS for headless server PID %s.\n' "$server_pid" >&2
    exit 1
}
rss_bytes=$((rss_kib * 1024))
printf 'Server PID %s VmRSS: %s KiB = %s bytes (limit: %s bytes / 75 MB decimal)\n' \
    "$server_pid" "$rss_kib" "$rss_bytes" "$RSS_LIMIT_BYTES"
if (( rss_bytes >= RSS_LIMIT_BYTES )); then
    printf 'FAIL: combined server/WM resident memory is not below 75 MB (decimal).\n' >&2
    exit 1
fi
printf 'PASS: all %s surface uploads were acknowledged and server RSS is within the limit.\n' "$SURFACE_COUNT"
