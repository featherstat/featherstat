#!/usr/bin/env bash
# Tries a built image: one container (setup, a page view, a restart), then the three
# of deploy/cluster-compose.yml with the leader killed. Uses ports 7700 to 7703.
#
#   docker build -t featherstat:ci . && tools/dockertest.sh featherstat:ci
set -euo pipefail
cd "$(dirname "$0")/.."
IMAGE=${1:-featherstat:ci}
JAR=$(mktemp)
NAME=featherstat-dockertest
compose() { docker compose -p featherstat-dockertest -f deploy/cluster-compose.yml "$@"; }
cleanup() {
  local code=$?
  if [ $code != 0 ]; then echo "FAILED at: $step"; docker logs --tail 20 $NAME 2>&1 || true; compose logs --tail 20 || true; fi
  docker rm -fv $NAME >/dev/null 2>&1 || true
  compose down -v >/dev/null 2>&1 || true
  rm -f "$JAR"
  exit $code
}
step=start
trap cleanup EXIT
say() { step=$1; echo "- $1"; }
until_ok() { local n=$1; shift; for _ in $(seq "$n"); do "$@" >/dev/null 2>&1 && return 0; sleep 1; done; "$@"; }
ask() { curl -fsS --max-time 15 -b "$JAR" "$@"; }
has() { local want=$1 out; shift; out=$("$@"); grep -q -- "$want" <<<"$out" || { echo "no $want in: ${out:0:300}"; return 1; }; }
setup() { # port token
  curl -fsS --max-time 15 -c "$JAR" -X POST "http://127.0.0.1:$1/api/setup" -H 'Content-Type: application/json' -H 'X-Featherstat-CSRF: 1' \
    -d '{"email":"ci@example.com","name":"CI","password":"a long enough password","token":"'"$2"'","project":{"name":"CI"},"source":{"name":"web","type":"website"}}' \
    | jq -er .key.token
}
view() { # port key id path
  has '"accepted":1' curl -fsS --max-time 15 -X POST "http://127.0.0.1:$1/e?k=$2" -H 'Content-Type: text/plain' \
    -H 'User-Agent: Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36' \
    -d '{"i":"'"$3"'","n":"pageview","u":"https://example.com'"$4"'"}'
}
stored() { has "$2" ask -X POST "http://127.0.0.1:$1/api/rows" -H 'Content-Type: application/json' -d '{"dataset":"events","from":0,"to":9999999999999,"filter":"site:ci"}'; }

say "one container starts, with the dashboard and the tracker inside"
docker run -d --name $NAME -p 127.0.0.1:7700:7700 -e FEATHERSTAT_SETUP_TOKEN=ci-token "$IMAGE" >/dev/null
until_ok 60 curl -fsS http://127.0.0.1:7700/api/health
has '<!doctype html' curl -fsS http://127.0.0.1:7700/
curl -fsS -o /dev/null http://127.0.0.1:7700/t.js
say "nothing but setup is served until the first admin exists"
test "$(curl -s -o /dev/null -w '%{http_code}' -X POST http://127.0.0.1:7700/api/rows -H 'Content-Type: application/json' -d '{"dataset":"events","from":0,"to":9999999999999}')" = 401
key=$(setup 7700 ci-token)
say "a page view is accepted, and is still there after a restart, as is the account"
view 7700 "$key" one /first-page
docker restart $NAME >/dev/null
until_ok 60 curl -fsS http://127.0.0.1:7700/api/health
until_ok 10 stored 7700 /first-page
say "the image's own healthcheck agrees"
healthy() { test "$(docker inspect --format '{{.State.Health.Status}}' $NAME)" = healthy; }
until_ok 60 healthy
docker rm -fv $NAME >/dev/null

say "three containers find each other"
docker tag "$IMAGE" featherstat:local
compose up -d --no-build
until_ok 60 curl -fsS http://127.0.0.1:7702/api/health
key=$(setup 7702 try-the-cluster)
leader() { ask "http://127.0.0.1:$1/api/health" | jq -er .cluster.leader; }
ready() { test "$(ask "http://127.0.0.1:$1/api/health" | jq '[.cluster.nodes[] | select(.voter and .up)] | length')" = "$2"; }
until_ok 60 ready 7702 3
view 7702 "$key" two /before
first=$(leader 7702); first=${first%%:*}
other=7701; [ "$first" = one ] && other=7702
say "the leader ($first) is killed: another one answers, with the account and the page view"
compose kill "$first"
changed() { local l; l=$(leader $other) && [ "${l%%:*}" != "$first" ]; }
until_ok 30 changed
view $other "$key" three /after
until_ok 10 stored $other /before
until_ok 10 stored $other /after
say "the killed one comes back"
compose up -d --no-build "$first"
until_ok 60 ready $other 3
echo PASS
