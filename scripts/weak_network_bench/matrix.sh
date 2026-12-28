#!/bin/bash
# matrix.sh <ivnc binary> <output dir> [scenario ...]
# Runs the acceptance scenarios of docs/WEAK_NETWORK.md one after another (7-8
# minutes for all nine; "upload" sends 12 MB in another 90 s and only runs
# when named). Needs root for the network namespaces.
D=$(cd "$(dirname "$0")" && pwd); B=$(realpath "$1"); O=$(realpath -m "$2"); shift 2
W=$(python3 -c "
import random;random.seed(4);v=30;o=[]
for i in range(150):
    v=min(150,max(30,v+random.choice([-25,-15,-5,5,15,25])));o.append(v)
print(o)")
declare -A S=(
 [lan]='{"net":{"delay":1},"tail":1000,"phases":[["still",4],["scroll",15],["still",5]]}'
 [5m]='{"net":{"kbit":5000,"delay":30,"queue":200},"tail":3000,"phases":[["still",4],["scroll",15],["still",10]]}'
 [2m]='{"net":{"kbit":2000,"delay":30,"queue":200},"tail":5000,"phases":[["still",4],["scroll",15],["still",10]]}'
 [1m]='{"net":{"kbit":1000,"delay":50,"queue":100},"tail":4000,"phases":[["scroll",15],["still",10]]}'
 [open]='{"early":true,"net":{"kbit":1000,"delay":50,"queue":100},"tail":2000,"phases":[["scroll",12],["still",5]]}'
 [far]='{"net":{"kbit":50000,"delay":100,"queue":200},"tail":2000,"phases":[["still",4],["scroll",15],["still",8]]}'
 [step]='{"net":{"kbit":20000,"delay":30,"queue":200},"tail":1000,"phases":[["scroll",6],["scroll",12,{"kbit":2000,"delay":30,"queue":200}],["scroll",18,{"kbit":20000,"delay":30,"queue":200}]]}'
 [wave]='{"net":{"kbit":40000,"delay":30,"queue":200},"tail":2000,"phases":[["scroll",10],["scroll",15,{"wave":'"$W"'}]]}'
 [upload]='{"upload":12000000,"net":{"kbit":10000,"delay":30,"queue":200,"up":2000},"tail":3000,"phases":[["still",4],["upload",65]]}'
 [two]='{"fast":true,"net":{"kbit":1000,"delay":50,"queue":300},"tail":2000,"phases":[["still",3],["scroll",12],["still",6]]}'
)
[ $# -gt 0 ] || set -- lan 5m 2m 1m open far step wave two
for s in "$@"; do
  echo "=== $s"
  timeout -k 5 180 node "$D/bench.mjs" "$B" "$O/$s" "${S[$s]}"
  ip netns | grep -q wn- && bash "$D/net.sh" down
done
