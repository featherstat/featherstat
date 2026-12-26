# Alerts and uptime checks

## Say where messages go

Open **Alerts**, then **Channels**, and press **New channel**.

| type | you need |
| --- | --- |
| Slack | an incoming webhook URL from Slack |
| Webhook | any address that accepts a JSON `POST` |
| Email | the address, and `FEATHERSTAT_SMTP_URL` and `FEATHERSTAT_SMTP_FROM` set on the server |

Press **Send test**. If it fails, the error is shown next to the channel.

## Make a rule from a template

Open **Alerts**. The templates are:

- A monitor is down
- Error rate above 5%
- p95 latency above 500 ms
- No events received for 10 minutes
- Disk above 90%

Choose **Error rate above 5%**. The editor has three parts:

1. **What to watch.** The same question editor as in a dashboard. It is split by
   service, so each service is judged alone.
2. **When to alert.** The limit, and how long it must last.
3. **Who to tell.** Your channel.

The preview shows how often this rule would have sent a message in the past. Use
it to choose a limit that is not noisy. Then save.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/alert-light.webp">
  <img src="../images/alert-dark.webp" alt="A rule with its value over time, the limit as a dashed line and the state of each service">
</picture>

A rule goes from OK to pending to firing and back to OK. You get a message when
it fires and when it is over. **Mute** stops the messages for a while.

## Check that a page is up

1. Open **Uptime** and press **New monitor**.
2. Enter a name, the URL, how often to check, and the status you expect, usually
   `200`.
3. Switch on **Notify when this monitor is down**, choose a channel, and choose
   how many checks must fail in a row. Two is a good start.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/uptime-light.webp">
  <img src="../images/uptime-dark.webp" alt="The Uptime page with two monitors, their availability and the last 24 hours">
</picture>

## Who watches Featherstat

If the machine stops, its alerts stop too. Use a heartbeat service that runs
somewhere else and give Featherstat its check-in address:

```sh
FEATHERSTAT_HEARTBEAT_URL=https://heartbeat.example.com/ping/abc
```

Featherstat calls it every minute while it is healthy. When the calls stop, the
other service tells you.

Next: [production](07-production.md)
