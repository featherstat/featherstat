# Three servers

One Featherstat server is enough for most sites. When it stops, though, nothing is
recorded until it is back. With three, another one takes over by itself: nobody
has to be woken up, and nothing that was accepted is lost.

Every server has a full copy of the data. One of them leads: it answers and it
records. The other two follow it, and any of the three can be opened: a follower
passes its visitors on to the leader.

| what happens | what you notice |
| --- | --- |
| A server that only follows stops | Nothing |
| The leader is stopped on purpose (an upgrade) | About 1 second without answers |
| The leader crashes, loses power or its network | About 5 seconds (4.7 to 6.6) without answers, then another one leads. On an overloaded machine it takes longer: 5 to 10 seconds as a rule, 26 at worst in our tests |
| A server comes back | It catches up from the others and is ready again |
| A server comes back with an empty disk | It gets a copy of everything first |
| Two of three are gone | The last one stops answering and recording, so that it can never disagree with the others. It goes on when one is back |

"Accepted" means that at least two of the three have it on disk. That is when a
sender gets its answer, so a crash cannot take back what was answered.

Requests that reach a working server during a takeover wait for up to 8 seconds
for the new leader. Those on their way to the server that broke get no answer. The
tracker in the browser sends them again by itself. Your own senders should repeat a request that failed (with an `Idempotency-Key`, so that
nothing is counted twice).

## Set it up

You need three machines that reach each other over a **private network**. What
the servers send each other is authenticated with a shared secret but not
encrypted: do not send it over the internet. Use a VPN such as WireGuard when
there is no private network.

Give all three these settings. Only the first line differs:

```bash
FEATHERSTAT_CLUSTER_ADDR=10.0.0.1:7710      # this server, as the others reach it
FEATHERSTAT_CLUSTER_PEERS=10.0.0.1:7710,10.0.0.2:7710,10.0.0.3:7710
FEATHERSTAT_CLUSTER_SECRET=                 # the same on all three: openssl rand -hex 24
FEATHERSTAT_TZ_OFFSET_MIN=60                # the same on all three
```

Then start them. The first one in the list begins with the data it has, so an
existing server becomes a cluster by being first. The other two must be new:
they get a copy. The cluster is ready when **Settings → Servers** shows three of
three.

Port 7710 is for the servers among themselves. Port 7700 stays what it was: the
dashboard, the tracker and the API.

| setting | what it does |
| --- | --- |
| `FEATHERSTAT_CLUSTER_ADDR` | the address of this server, as the others reach it. Set = part of a cluster |
| `FEATHERSTAT_CLUSTER_PEERS` | the addresses of all servers, this one too, in the same order everywhere. An odd number, three or more |
| `FEATHERSTAT_CLUSTER_SECRET` | random text of at least 16 characters, the same everywhere |
| `FEATHERSTAT_CLUSTER_BIND` | where to listen for the others (default: all interfaces, the port of the address above) |
| `FEATHERSTAT_CLUSTER_LOG_MB` | how much of the recent changes to keep for servers that were away (default 512). One that was away longer gets a new copy of everything |
| `FEATHERSTAT_CLUSTER_REPLACE_DATA` | `true`: a server that has data of its own may join, and loses that data |

### Send visitors to a server that works

Something has to send visitors to one of the three. Put a load balancer in front
that asks each server `GET /api/health` every few seconds and leaves out the ones
that do not answer `200`. All three can get traffic. A server without a leader
answers `503`.

A load balancer on one machine of your own is again a single thing that can
break. Use the one of your hosting provider, or run a second one.

With [Caddy](https://caddyserver.com):

```
stats.example.com {
    reverse_proxy 10.0.0.1:7700 10.0.0.2:7700 10.0.0.3:7700 {
        health_uri /api/health
        health_interval 2s
        health_timeout 2s
        lb_try_duration 10s
    }
}
```

### Try it on one machine

[deploy/cluster-compose.yml](../deploy/cluster-compose.yml) starts three servers with
Docker, on the ports 7701, 7702 and 7703. It is for trying things out: with one
machine, one power cut stops all three.

```bash
docker compose -f deploy/cluster-compose.yml up -d --build
docker compose -f deploy/cluster-compose.yml kill one     # another one leads now
docker compose -f deploy/cluster-compose.yml up -d one    # and this one is back
```

## Know when a server is gone

A cluster that lost one server works as before, so it is easy to miss. Make an
alert on the metric `featherstat.cluster.ready` that fires below 3.
`featherstat.cluster.behind` says how many changes the slowest server lacks.

Settings → Servers shows the same, and `GET /api/health` has it under `cluster`
when you are signed in.

## Everyday work

**Upgrade.** One server at a time: stop it, replace the binary, start it, and wait
until Settings → Servers shows it as ready. Take the leader last. It hands over
when it is stopped with `SIGTERM`.

A version that adds a new kind of data needs one more step. A server that still runs
the old version cannot store it, stops following, and says "upgrade this node" in its
log until its binary is replaced. The first version with traces is one: while the
upgrade is under way, set `FEATHERSTAT_TRACE_SAMPLE=0` on the new ones, and remove it
when all three are upgraded.

**Replace a machine.** Start the new one with the same address and an empty disk.
It takes the place of the old one. If the address has to change, stop all three,
change the list on all of them, and start over from one (below).

**Backups.** Still needed: a deletion by mistake is deleted on all three. Every
server makes its own when `FEATHERSTAT_BACKUP_EVERY` is set.

**Accounts and projects.** Change them on the dashboard. The commands `featherstat
user`, `project`, `source` and `seed` refuse to change one server of a cluster.

### Starting over from one node

For restoring a backup, a new list of addresses, or when nobody can sign in:

1. Stop all three.
2. On every one, move the directory `featherstat.duckdb.raft` (next to the
   database) away.
3. On the first one of the list, do what has to be done: `featherstat --db … restore
   --from …`, or `featherstat --db … user add …`.
4. On the other two, move the database away as well.
5. Start all three. The first one begins with its data and the others get a copy.

To go back to a single server, do steps 1 and 2 and start one of them without
the cluster settings.

## What it costs

Measured on 2026-12-26 with `tools/loadtest.py`, one server against three, new
databases, all on one busy laptop (Apple M3 Pro). Three real machines share neither disk nor
processor, but add the way between them.

| 5,000 events a second, with requests, logs and metrics (15,500 rows a second) | one server | three servers |
| --- | ---: | ---: |
| accepted | all | all |
| time until a page view is acknowledged, typical | 4 ms | 15 ms |
| the slowest 5% | over 7 ms | over 32 ms |

Reading costs nothing extra: the leader answers from its own copy. Opened through
a follower, an answer takes one more hop.

The disk holds the data three times, once on each server, plus up to 512 MB of
recent changes.

## What it does not do

- It does not add capacity: every server stores everything, and one does the
  work. [CAPACITY.md](CAPACITY.md) says how far one goes.
- It does not work with two servers. Losing either one would stop both.
- It is not for servers far apart. Every acknowledgement waits for the second
  copy, so the way between the servers is part of it.
- The last seconds of the Live page, rate limits and the answer cache are not
  copied. They start empty on the new leader.

## How it was tested

`tools/clustertest.py` runs three servers, sends numbered events to all of them,
and meanwhile kills, freezes, cuts off, wipes and restarts them. Afterwards it
opens the three databases and compares them: every accepted event exactly once
on every server, the same accounts and dashboards, and charts that agree with
the raw rows.

On 2026-12-26, seven runs of it with 41 failures: leaders and followers killed with
`kill -9` (some five times in a row while they were catching up), frozen for six
seconds, cut off from the network, stopped, all three killed at once, and disks
wiped. 182,842 events were accepted. None was missing on any server and none was
there twice.

| failure | times | without an answer for |
| --- | ---: | ---: |
| Leader killed | 12 | 4.7 to 5.8 s |
| Leader frozen | 5 | 5.2 to 6.2 s |
| Leader cut off from the network | 5 | 5.5 to 6.1 s |
| Leader killed and its disk wiped | 3 | 4.7 to 6.6 s |
| Leader stopped on purpose | 6 | 0.2 to 1.1 s |
| All three killed and started again | 2 | 0.7 to 1.1 s |
| A follower killed | 1 | 0.1 s |
| A follower killed five times in a row | 3 | not measured |
| A follower killed and its disk wiped | 4 | not measured |

That was three processes on one computer with a network the test can cut, not
three machines in a data center.

The servers agree through [Raft](https://raft.github.io), with the
[OpenRaft](https://github.com/databendlabs/openraft) library.
