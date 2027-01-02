#!/usr/bin/env bash
set -euo pipefail

if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_ENVIRONMENT:-} != github-hosted ]]; then
    echo 'Refusing to run outside a GitHub-hosted Actions runner.' >&2
    exit 1
fi

service=essorun-server
unit=$service.service
unit_file=/etc/systemd/system/$unit
program=/usr/local/bin/$service
data=/var/lib/$service

missing_account_entry() {
    local result=0
    getent "$1" "$service" >/dev/null || result=$?
    [[ $result == 2 ]]
}

missing_unit() {
    local state
    state=$(systemctl show -p LoadState --value "$unit") || {
        printf 'Could not read the systemd load state of %s.\n' "$unit" >&2
        return 2
    }
    [[ $state == not-found && ! -e $unit_file && ! -L $unit_file ]]
}

unit_check=0
missing_unit || unit_check=$?
if (( unit_check > 1 )); then
    exit "$unit_check"
fi
if ! missing_account_entry passwd || ! missing_account_entry group ||
    [[ -e $data || -L $data || -e $program || -L $program ]] ||
    command -v "$service" >/dev/null || (( unit_check != 0 )); then
    echo 'Refusing to run without a clean runner. Check the user, group, folder, program and unit.' >&2
    exit 1
fi

set +x
export LC_ALL=C
umask 077
work=$(mktemp -d)
marker=essorun-install-${work##*.}
probe_unit=$marker.service

check() {
    step=$1
    printf '\n%s\n' "$step"
}

finish() {
    local result=$?
    if (( result != 0 )); then
        printf 'Check failed (%s): %s\n' "$result" "$step" >&2
        sudo systemctl status --no-pager --full "$unit" "$probe_unit" >&2 || true
        sudo journalctl --no-pager -n 40 -u "$unit" -u "$probe_unit" >&2 || true
    fi
    rm -rf -- "$work"
}

step='Set up the test'
trap finish EXIT

build=$PWD/target/release/$service
docs=docs/server.md
[[ -x $build && -r $docs ]]
port=443
restore_port=8443

install_server() {
    local command
    printf -v command '%q ' sudo -- "$build" install "$@"
    # Flush the private transcript and return the install exit code.
    SHELL=/bin/bash timeout --kill-after=5s 90s \
        script -q -e -f -c "$command" "$work/install.log" <<< yes >/dev/null
}

has_status() {
    sudo "$program" status 2>/dev/null | grep -Fx -- "$1" >/dev/null
}

check_tcp() {
    timeout 3 bash -c 'exec 3<>"/dev/tcp/$1/$2"' bash "$1" "$port"
}

main_pid() {
    systemctl show -p MainPID --value "$1"
}

wait_for() {
    local attempt result
    for ((attempt = 0; attempt < 30; attempt++)); do
        if "$@"; then
            return 0
        else
            result=$?
        fi
        (( result == 1 )) || return "$result"
        sleep 1
    done
    return 1
}

check 'Set up two private addresses. Allow TCP tests only from this machine.'
# A route lookup sends no traffic. Use the runner's source address.
primary=$(ip -4 route get 192.0.2.1 | awk '{for (i=1; i<NF; i++) if ($i=="src") {print $(i+1); break}}')
case "$primary" in
    10.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*|192.168.*) ;;
    *) echo 'The runner has no private IPv4 source address.' >&2; exit 1 ;;
esac
late=192.168.254.254
existing=$(ip -o -4 addr show to "$late/32")
[[ -z $existing ]]
for ip_address in "$primary" "$late"; do
    # Even if the runner has inbound NAT, only local connections can reach these ports.
    sudo iptables -w -I INPUT ! -i lo -d "$ip_address" -p tcp \
        -m multiport --dports "$port,$restore_port" -j DROP
done

check 'Install on port 443. Check Empty, the open address and a TCP connection.'
install_server --listen "$primary:$port"
has_status 'Empty. Waiting for the first start.'
has_status "Address $primary:$port: open."
check_tcp "$primary"
sudo "$program" address > "$work/address-before"
folder_before=$(sudo stat -c '%U:%G %a' "$data")
[[ $folder_before == "$service:$service 700" ]]

check 'Send SIGKILL to the main process. Wait for a new PID that answers.'
old_pid=$(main_pid "$unit")
[[ $old_pid =~ ^[1-9][0-9]*$ ]]
sudo systemctl kill --signal=KILL --kill-whom=main "$unit"
restarted() {
    local pid
    pid=$(main_pid "$unit") && [[ $pid =~ ^[1-9][0-9]*$ && $pid != "$old_pid" ]] &&
        has_status "Address $primary:$port: open."
}
wait_for restarted
check_tcp "$primary"

check 'Reinstall with both addresses. Check that the full line, owner and mode stay the same.'
sudo ip addr add "$late/32" dev lo
install_server --listen "$primary:$port" --listen "$late:$port"
sudo "$program" address > "$work/address-after"
cmp -s "$work/address-before" "$work/address-after"
[[ $(sudo stat -c '%U:%G %a' "$data") == "$folder_before" ]]
has_status "Address $primary:$port: open."
has_status "Address $late:$port: open."
check_tcp "$late"

check 'Install with the first address missing. Add it and check that the same process opens it.'
sudo ip addr del "$late/32" dev lo
install_server --listen "$late:$port" --listen "$primary:$port"
grep -Fq -- "Address $late:$port: not open. The server keeps trying." "$work/install.log"
grep -Fq 'first-start and address print the first address.' "$work/install.log"
has_status "Address $late:$port: not open."
has_status "Address $primary:$port: open."
pid=$(main_pid "$unit")
[[ $pid =~ ^[1-9][0-9]*$ ]]
sudo ip addr add "$late/32" dev lo
wait_for has_status "Address $late:$port: open."
check_tcp "$late"
[[ $(main_pid "$unit") == "$pid" ]]

check 'Read the running process IDs, supplementary groups, capabilities, NoNewPrivs and Seccomp.'
server_uid=$(id -u "$service")
server_gid=$(getent group "$service" | cut -d: -f3)
[[ $server_uid =~ ^[1-9][0-9]*$ && $server_gid =~ ^[1-9][0-9]*$ ]]
(( server_uid < 900 && server_gid < 900 ))
[[ $(id -g "$service") == "$server_gid" ]]
sudo cat "/proc/$pid/status" > "$work/proc-status"
status_field() {
    awk -v field="$1:" '$1 == field {$1=""; sub(/^ /, ""); print; found=1} END {exit !found}' \
        "$work/proc-status"
}
[[ $(status_field Uid) == "$server_uid $server_uid $server_uid $server_uid" ]]
[[ $(status_field Gid) == "$server_gid $server_gid $server_gid $server_gid" ]]
groups=$(status_field Groups)
[[ -z $groups || $groups == "$server_gid" ]]
# Port 443 needs CAP_NET_BIND_SERVICE (bit 10). Eff is what the process can
# use, Prm what it may enable, Bnd the ceiling, and Amb what exec keeps.
# Inh must include that same bit for it to be ambient across exec.
for field in CapEff CapPrm CapBnd CapAmb CapInh; do
    [[ $(status_field "$field") == 0000000000000400 ]]
done
[[ $(status_field NoNewPrivs) == 1 && $(status_field Seccomp) == 2 ]]

check 'Use the installed unit settings to try real writes inside a second service.'
outside=(/etc /usr/local/bin /var/lib /home /root /run /run/lock /opt)
blocked_writes=()
for dir in "${outside[@]}"; do
    sudo install -d -o "$server_uid" -g "$server_gid" -m 700 "$dir/$marker"
    # The control write shows that normal file permissions permit these writes.
    # /root is already private on the host. Test the combined restrictions there.
    if [[ $dir != /root ]]; then
        sudo -u "$service" /bin/sh -ec ': > "$1/control"' sh "$dir/$marker"
    fi
    blocked_writes+=("$dir/$marker/write")
done
# A direct creation also works for the host's queue filesystem, which has no subfolders.
for dir in /dev/shm /dev/mqueue; do
    path=$dir/$marker
    sudo -u "$service" /bin/sh -ec 'set -C; : > "$1"' sh "$path"
    sudo -u "$service" rm -- "$path"
    blocked_writes+=("$path")
done
sudo install -d -o "$server_uid" -g "$server_gid" -m 700 "$data/$marker"
cat > "$work/probe.sh" <<'EOF'
set -eu
marker=$1
shift
for path do
    if ( : > "$path" ) 2>/dev/null; then
        printf 'Unexpectedly wrote to %s\n' "$path" >&2
        exit 1
    fi
    printf 'Write blocked at %s\n' "$path"
done
: > "/tmp/$marker"
: > "/var/tmp/$marker"
: > "/var/lib/essorun-server/$marker/sandbox-ok"
exec /bin/sleep 120
EOF
sudo install -m 644 "$work/probe.sh" "$data/$marker/probe.sh"
probe_file=/etc/systemd/system/$probe_unit
sudo sed "s|^ExecStart=.*|ExecStart=/bin/sh $data/$marker/probe.sh $marker ${blocked_writes[*]}|" "$unit_file" |
    sudo tee "$probe_file" >/dev/null
sudo systemctl daemon-reload
sudo systemctl start "$probe_unit"
wait_for sudo test -f "$data/$marker/sandbox-ok"
probe_pid=$(main_pid "$probe_unit")
[[ $probe_pid =~ ^[1-9][0-9]*$ ]]
for dir in /tmp /var/tmp; do
    sudo test -f "/proc/$probe_pid/root$dir/$marker"
    sudo test ! -e "$dir/$marker"
done
sudo journalctl --no-pager -o cat -u "$probe_unit"
sudo systemctl stop "$probe_unit"
sudo rm "$probe_file"
sudo systemctl daemon-reload
for dir in "${outside[@]}" "$data"; do
    sudo rm -r -- "$dir/$marker"
done

check 'Follow the four documented restore steps twice and keep both old databases.'
restore_docs=$(sed -n '/^If you \[installed\](#install) the server, bring a backup back/,/^The command-line tool can reopen/p' "$docs")
move_old=$(awk '/^ +```$/ {if (block) exit; block=1; next} block' <<< "$restore_docs")
copy_backup=$(sed -n 's/^ *\(sudo install .*<backup>.*\)$/\1/p' <<< "$restore_docs")
run_restore=$(sed -n 's/^ *\(sudo -u .* run --restore .*\)$/\1/p' <<< "$restore_docs")
start_service=$(awk -F'`' '/^4\. Run `sudo / {print $2}' <<< "$restore_docs")
[[ -n $move_old && -n $copy_backup && -n $run_restore && -n $start_service ]]
sudo python3 - "$data/server.db" "$work/backup.db" <<'PY'
import sqlite3
import sys
from contextlib import closing

with closing(sqlite3.connect(sys.argv[1])) as source, closing(sqlite3.connect(sys.argv[2])) as backup:
    source.backup(backup)
PY

restore_once() {
    local manual_pid result=0
    local moved
    local argument='"$1"'
    moved=$(bash -ec "$move_old")
    old_dir=${moved#Keeping the old database in }
    [[ $old_dir =~ ^/root/essorun-old\.[[:alnum:]]{8}$ ]]
    sudo test -s "$old_dir/server.db"
    bash -ec "${copy_backup//'<backup>'/$argument}" bash "$work/backup.db"
    # Bash ignores SIGINT for background jobs without job control. Reset it
    # before timeout so the restore can stop on the documented interrupt.
    env --default-signal=INT timeout --signal=INT --kill-after=5s 8s bash -ec \
        "exec ${run_restore//'<address:port>'/$argument}" bash "$late:$restore_port" &
    manual_pid=$!
    wait_for has_status 'Closed for restore.'
    wait "$manual_pid" || result=$?
    [[ $result == 124 ]]
    bash -ec "$start_service"
    wait_for has_status 'Closed for restore.'
}

restore_once
first_old=$old_dir
sudo cp -- "$first_old/server.db" "$work/first-old.db"
restore_once
[[ $first_old != "$old_dir" ]]
sudo cmp -s -- "$first_old/server.db" "$work/first-old.db"
sudo test -s "$old_dir/server.db"
sudo rm -r -- "$first_old" "$old_dir"

check 'Follow Take it away, including the data and user commands. Check that all are gone.'
removal=$(awk -F'`' '
    /^### Take it away$/ {section=1; next}
    section && /^##/ {exit}
    section && /^```$/ {block=!block; next}
    block {print}
    section && /^`sudo / {print $2}
' "$docs")
[[ -n $removal ]]
bash -ec "$removal"
wait_for missing_unit
[[ ! -e $program && ! -L $program && ! -e $data && ! -L $data ]]
[[ -z $(command -v "$service") ]]
missing_account_entry passwd
missing_account_entry group
process_result=0
pgrep -u "$server_uid" >/dev/null || process_result=$?
[[ $process_result == 1 ]]
sudo ip addr del "$late/32" dev lo
for ip_address in "$primary" "$late"; do
    sudo iptables -w -D INPUT ! -i lo -d "$ip_address" -p tcp \
        -m multiport --dports "$port,$restore_port" -j DROP
done
echo 'All install checks passed.'
