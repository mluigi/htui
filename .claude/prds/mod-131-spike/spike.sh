#!/usr/bin/env bash
# MOD-131 spike: stream-local forwarding of a relay socket over ssh, sun_path limits,
# stale socket handling, mux sessions. Runs a user-level sshd on 127.0.0.1:2222.
# Needs openssh-client/-server 9.6p1-3ubuntu13.20 and libwrap0 7.6.q-33 debs (Ubuntu noble) extracted
# with dpkg-deb -x into /tmp/sshdeb/root (no ssh is installed in an hr sandbox). Results: mod-131 PRD "Evidence".
set -u
R=/tmp/sshdeb/root
export LD_LIBRARY_PATH=$R/usr/lib/x86_64-linux-gnu
S=$(cd "$(dirname "$0")" && pwd); PY=${PY:-$(readlink -f "$(command -v python3)")}
SSH=$R/usr/bin/ssh
W=/tmp/mod131-spike-w; rm -rf $W; mkdir -p $W/remote $W/local; chmod 700 $W
$R/usr/bin/ssh-keygen -q -t ed25519 -N '' -f $W/hostkey
$R/usr/bin/ssh-keygen -q -t ed25519 -N '' -f $W/userkey
cp $W/userkey.pub $W/authorized_keys
cat > $W/sshd_config <<EOF
Port 2222
ListenAddress 127.0.0.1
HostKey $W/hostkey
PidFile $W/sshd.pid
AuthorizedKeysFile $W/authorized_keys
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
AllowStreamLocalForwarding yes
StreamLocalBindUnlink no
EOF
$R/usr/sbin/sshd -f $W/sshd_config -E $W/sshd.log || { cat $W/sshd.log; exit 1; }
sleep 0.5
echo "127.0.0.1 $(cut -d' ' -f1-2 $W/hostkey.pub)" | sed 's/^127.0.0.1/[127.0.0.1]:2222/' > $W/known_hosts
O=(-F /dev/null -i $W/userkey -p 2222 -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$W/known_hosts -o ExitOnForwardFailure=yes -o LogLevel=ERROR)

# local "relay listener": echo server on a unix socket
python3 -I $S/echo.py $W/local/l.sock & EPID=$!
sleep 0.3

echo "== T1 basic -R remote.sock:local.sock, client on remote side"
$SSH "${O[@]}" -T -R $W/remote/r.sock:$W/local/l.sock 127.0.0.1 \
  "$PY -I $S/client.py $W/remote/r.sock hello; ls -l $W/remote/r.sock; stat -c %a $W/remote/r.sock" ; echo "exit=$?"
echo "after session: remote socket left? $(ls $W/remote/ 2>&1)"

echo "== T2 stale socket with StreamLocalBindUnlink=no"
$SSH "${O[@]}" -T -R $W/remote/r.sock:$W/local/l.sock 127.0.0.1 "$PY -I $S/client.py $W/remote/r.sock again" ; echo "exit=$?"

echo "== T3 per-session unique path + rm after"
P=$W/remote/s-$RANDOM.sock
$SSH "${O[@]}" -T -R $P:$W/local/l.sock 127.0.0.1 "$PY -I $S/client.py $P uniq; rm -f $P" ; echo "exit=$?"

echo "== T4 long remote path (>108)"
LONG=$W/remote/$(printf 'x%.0s' $(seq 1 110))
mkdir -p $(dirname $LONG)
$SSH "${O[@]}" -T -R $LONG.sock:$W/local/l.sock 127.0.0.1 "echo ran" ; echo "exit=$?"

echo "== T5 missing remote dir"
$SSH "${O[@]}" -T -R $W/nope/r.sock:$W/local/l.sock 127.0.0.1 "echo ran" ; echo "exit=$?"

echo "== T6 stdin preamble: token line then payload, read by remote shim"
printf 'TOKEN=abc123\nHTUI_X=1\n\nbody-from-stdin\n' | $SSH "${O[@]}" -T 127.0.0.1 \
  'IFS= read -r t; IFS= read -r x; IFS= read -r blank; echo "got:$t $x"; cat' ; echo "exit=$?"

echo "== T7 ControlMaster: master w/o forwards, session adds its own -R"
CP=$W/cm.sock
$SSH "${O[@]}" -o ControlMaster=yes -o ControlPath=$CP -o ControlPersist=30 -N -f 127.0.0.1 ; echo "master exit=$?"
P2=$W/remote/m-$RANDOM.sock
$SSH "${O[@]}" -o ControlPath=$CP -T -R $P2:$W/local/l.sock 127.0.0.1 "$PY -I $S/client.py $P2 via-mux; rm -f $P2" ; echo "exit=$?"
echo "after mux session: forward still listening? $(ls $W/remote/ 2>&1)"
P3=$W/remote/m2-$RANDOM.sock
$SSH "${O[@]}" -o ControlPath=$CP -T -R $P3:$W/local/l.sock 127.0.0.1 "$PY -I $S/client.py $P3 via-mux-2" ; echo "exit=$?"
$SSH "${O[@]}" -o ControlPath=$CP -O exit 127.0.0.1 2>&1

echo "== T8 remote kill of process group by recorded pid"
$SSH "${O[@]}" -T 127.0.0.1 'setsid sh -c "echo \$\$ > '$W'/pg.pid; sleep 300 & sleep 300" </dev/null >/dev/null 2>&1 & sleep 0.5; echo pgid=$(cat '$W'/pg.pid)'
PG=$(cat $W/pg.pid)
$SSH "${O[@]}" -T 127.0.0.1 "kill -TERM -- -$PG; sleep 0.3; pgrep -g $PG || echo 'group gone'"

echo "== T9 local ssh client killed: does remote process die?"
$SSH "${O[@]}" -T 127.0.0.1 'echo $$ > '$W'/rsh.pid; exec sleep 300' & SP=$!
sleep 0.8; kill -9 $SP; sleep 1.0
RP=$(cat $W/rsh.pid); if kill -0 $RP 2>/dev/null; then echo "remote sleep $RP still alive after client SIGKILL"; else echo "remote died"; fi
kill $RP 2>/dev/null

kill $EPID; kill $(cat $W/sshd.pid)
echo "--- sshd log tail"; tail -15 $W/sshd.log
