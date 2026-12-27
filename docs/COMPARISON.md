# Comparison

What other tools say about themselves, on their own pages, checked on 2026-12-26.
A dash means we did not confirm it either way: it does not mean "no". These
products change often. If something is wrong, please open an issue. The names belong
to their owners; Featherstat is not connected with any of them.

| | Featherstat | Google Analytics | Plausible | Umami | PostHog | Datadog |
| --- | --- | --- | --- | --- | --- | --- |
| On your own server | Yes | – | Yes [2] | Yes [6] | Yes, "officially unsupported" [9] | No, hosted by Datadog [15] |
| License | Apache-2.0 | – | AGPL-3.0 (self-hosted edition) [2] | MIT [7] | MIT (self-hosted) [9] | – |
| What you run yourself | one program, one file | – | the app, PostgreSQL and ClickHouse [3] | the app and PostgreSQL [6] | Docker Compose with 4 vCPU, 16 GB memory, 30 GB disk [9] | – |
| Cookies on your site by default | None | `_ga`, two years [1] | None [4] | None [8] | cookie and local storage, can be turned off [10] | `_dd_s_v2`, with browser monitoring [16] |
| Funnels | Yes | Yes [1] | Yes, not in the self-hosted edition [2] | Yes [8] | Yes [11] | Yes [17] |
| Session replay | No | – | No [5] | Yes [8] | Yes [12] | Yes [17] |
| Logs | Yes | – | – | – | Yes [13] | Yes [18] |
| Trace view | Yes, for OpenTelemetry | – | – | – | Beta [14] | Yes [19] |
| Uptime checks | Yes | – | – | – | – | Yes [20] |
| Links to ad networks | No | Google Ads [1] | – | – | – | – |

## What Featherstat does not do

- No ad reports and no links to ad networks.
- No session replay and no heatmaps.
- No service map drawn from traces, and no OTLP over gRPC without a Collector.
  The trace view shows one request at a time.
- One server is comfortable up to about one million events a day.
- Visitor ids change every day. "Did this visitor come back next week" needs
  signed-in users and `featherstat.identify`.
- It is new. There is no release yet.

## What is different

- Product analytics, requests, logs, metrics and uptime are in one database, so
  one question can use all of them. For example: do visits that hit an error sign
  up less often?
- There is no separate database to run. Backup is one file.
- The time of every answer is on the screen, and the
  [slow ones are published too](PERFORMANCE.md#the-slowest-answers).

## Sources

1. Google Analytics: [cookies](https://support.google.com/analytics/answer/11397207), [funnel exploration](https://support.google.com/analytics/answer/9327974), [Google Ads links](https://support.google.com/analytics/answer/9379420)
2. Plausible: [self-hosted Community Edition](https://plausible.io/self-hosted-web-analytics), [self-hosting docs](https://plausible.io/docs/self-hosting)
3. Plausible: [compose file](https://raw.githubusercontent.com/plausible/community-edition/HEAD/compose.yml)
4. Plausible: [self-hosted page](https://plausible.io/self-hosted-web-analytics)
5. Plausible: [when not to use Plausible](https://plausible.io/when-not-to-use-plausible)
6. Umami: [install](https://docs.umami.is/docs/install)
7. Umami: [source code](https://github.com/umami-software/umami)
8. Umami: [features](https://umami.is/features)
9. PostHog: [self-hosting](https://posthog.com/docs/self-host)
10. PostHog: [persistence](https://posthog.com/docs/libraries/js/persistence)
11. PostHog: [funnels](https://posthog.com/docs/product-analytics/funnels)
12. PostHog: [session replay](https://posthog.com/docs/session-replay)
13. PostHog: [logs](https://posthog.com/docs/logs)
14. PostHog: [traces beta, July 2026](https://posthog.com/blog/traces-beta)
15. Datadog: [sites](https://docs.datadoghq.com/getting_started/site/)
16. Datadog: [browser monitoring cookies](https://docs.datadoghq.com/real_user_monitoring/browser/troubleshooting/)
17. Datadog: [product analytics](https://docs.datadoghq.com/product_analytics/)
18. Datadog: [logs](https://docs.datadoghq.com/logs/)
19. Datadog: [tracing](https://docs.datadoghq.com/tracing/)
20. Datadog: [synthetic tests](https://docs.datadoghq.com/synthetics/)
