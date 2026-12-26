# Production: HTTPS, backups, upgrades

## Put HTTPS in front

Keep Featherstat on `127.0.0.1` and let a reverse proxy take the public address.
With [Caddy](https://caddyserver.com) this is the whole file, and certificates are
automatic:

```
stats.example.com {
	reverse_proxy 127.0.0.1:7700 {
		header_up X-Real-IP {remote_host}
		header_up -CF-Connecting-IP
		header_up -Fly-Client-IP
		header_up -CF-IPCountry
		header_up -CF-Region
		header_up -CF-IPCity
		header_up -CF-IPLatitude
		header_up -CF-IPLongitude
	}
}
```

The `header_up` lines pass on the real address of the visitor and remove headers
that a visitor could fake. [`deploy/Caddyfile`](../../deploy/Caddyfile) has the
same with comments, and says what to change behind Cloudflare.

Then tell Featherstat its public address, so links in alerts are right:

```sh
FEATHERSTAT_PUBLIC_URL=https://stats.example.com
```

## Set the time zone

Days start at midnight in the server's home time zone. In a container that is
UTC. Set the minutes east of UTC before you collect data:

```sh
FEATHERSTAT_TZ_OFFSET_MIN=60     # Central European winter time
```

## Run it as a service

- **Docker**: `docker-compose.yml` already restarts the container, checks its
  health and makes a backup every 6 hours.
- **systemd**: [`deploy/featherstat.service`](../../deploy/featherstat.service)
  has the unit and the install commands. It expects the layout that
  [`tools/package.sh`](../../tools/package.sh) builds.

## Back up

```sh
FEATHERSTAT_BACKUP_EVERY=6h
FEATHERSTAT_BACKUP_KEEP=7
FEATHERSTAT_BACKUP_DIR=/mnt/backup/featherstat     # another disk
```

A backup is a full copy of the one database file, made while the server runs. Put
it on another disk or copy it to another machine. A backup on the disk that dies
is not a backup.

To make one now, create a key with the `admin` scope in **Settings**, **API
keys**:

```sh
curl -X POST https://stats.example.com/api/admin/backup -H "Authorization: Bearer $ADMIN_KEY"
```

## Practise the restore

Do this once before you need it. Stop the server first.

```sh
./target/release/featherstat --db data/featherstat.duckdb \
  restore --from /mnt/backup/featherstat/featherstat-20270101T060000Z.duckdb --force
```

The old database is kept next to it as `*.before-restore-<time>`. Everything that
arrived after the backup was made is gone, so the backup interval is the most you
can lose.

## Upgrade

1. Read the [changelog](../../CHANGELOG.md). Before version 1.0, a minor version
   can change behaviour.
2. Make a backup.
3. Get the new code and build it:

   ```sh
   git pull
   docker compose up -d --build        # with Docker
   ```

   ```sh
   git pull
   cargo build --release               # from source
   (cd web && npm ci && npm run build)
   # then restart the server
   ```

The database is upgraded at the first start. While the server is stopped the
tracker keeps its events and tries again for a while, so a short restart does not
lose visits.

## Keep recording when a server fails

One server is a single thing that can break. With three, another one takes over
after about five seconds, and upgrades take about one:
[Three servers](../CLUSTER.md).

## Decide how long to keep data

By default everything is kept. You can delete single rows after some days and
keep the summaries, so most charts still work:

```sh
FEATHERSTAT_RETENTION=logs=14,requests=30,events=400
```

## Before you go live

- [ ] The public address uses HTTPS, and port 7700 is not open to the internet.
- [ ] Every source has its own key, and websites have their allowed domains set.
- [ ] Backups go to another disk, and you have tried a restore.
- [ ] A heartbeat service watches the server.
- [ ] You have read the [privacy checklist](../PRIVACY.md).

All settings are in [SETTINGS.md](../SETTINGS.md). How much one server takes is in
[CAPACITY.md](../CAPACITY.md).
