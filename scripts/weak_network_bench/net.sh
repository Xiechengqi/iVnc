#!/bin/bash
# net.sh up|down|rate <kbit|none> <one-way ms> <queue ms> [uplink kbit] : two private namespaces joined by a shaped veth pair.
S=wn-srv; C=wn-cli; F=wn-fast
shape() { # ns dev kbit delay queue
  ip netns exec $1 tc qdisc del dev $2 root 2>/dev/null
  [ "$3" = none ] && { ip netns exec $1 tc qdisc add dev $2 root netem delay ${4}ms limit 20000; return; }
  ip netns exec $1 tc qdisc add dev $2 root handle 1: netem delay ${4}ms limit 20000
  ip netns exec $1 tc qdisc add dev $2 parent 1:1 handle 2: tbf rate ${3}kbit burst 16kb latency ${5}ms
}
case $1 in
 up) ip netns add $S; ip netns add $C; ip link add wns0 netns $S type veth peer name wnc0 netns $C
     ip -n $S addr add 10.77.0.1/24 dev wns0; ip -n $C addr add 10.77.0.2/24 dev wnc0
     for n in $S $C; do ip -n $n link set lo up; done; ip -n $S link set wns0 up; ip -n $C link set wnc0 up
     ip netns exec $S ethtool -K wns0 tso off gso off gro off >/dev/null 2>&1; ip netns exec $C ethtool -K wnc0 tso off gso off gro off >/dev/null 2>&1;;
 fast) ip netns add $F; ip link add wns1 netns $S type veth peer name wnf0 netns $F
     ip -n $S addr add 10.78.0.1/24 dev wns1; ip -n $F addr add 10.78.0.2/24 dev wnf0
     ip -n $F link set lo up; ip -n $S link set wns1 up; ip -n $F link set wnf0 up;;
 delay) ip netns exec $S tc qdisc change dev wns0 root handle 1: netem delay ${2}ms limit 20000;;
 down) ip netns list | grep -q $F && { ip netns pids $F | xargs -r kill -9; ip netns del $F; }
     ip netns pids $S | xargs -r kill -9; ip netns pids $C | xargs -r kill -9; ip netns del $S; ip netns del $C;;
 rate) shape $S wns0 $2 $3 $4; shape $C wnc0 ${5:-none} $3 $4;;
esac
