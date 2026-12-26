# Security

## Report a problem

Please do not open a public issue for a security problem. Use **Report a
vulnerability** on the repository's *Security* tab: only the maintainer sees it.
Say what an attacker needs, what they get, and how to repeat it.

This is a small open source project without a support contract. Reports are read
and answered as time allows, and there is no bug bounty.

Only the newest version gets fixes.

## Before you put it on the internet

- Put a reverse proxy with HTTPS in front ([docs/OPERATIONS.md](docs/OPERATIONS.md)).
- Never use `--demo` for real data: it has no sign-in.
- Give the `editor` role to people you trust: editors run read-only SQL over all
  projects, and choose the addresses that uptime checks and webhooks call,
  private ones included. `FEATHERSTAT_SQL_ROLE=admin` keeps SQL to admins.
- Keep the ports between clustered servers on a private network. That traffic is
  not encrypted ([docs/CLUSTER.md](docs/CLUSTER.md)).
- Update when a new version is out, and keep backups.
