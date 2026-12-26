# Track events and build a funnel

A pageview says where people went. An event says what they did.

## Track a click without JavaScript

```html
<button data-fs-event="signup_click" data-fs-prop-place="hero">Start free</button>
```

A click stores an event called `signup_click` with the property `place` = `hero`.

## Track an event from code

```html
<script>
  window.featherstat = window.featherstat || function () { (featherstat.q = featherstat.q || []).push(arguments) }
</script>
```

Put this small line before the tracker's script tag. Then you can call it before
the script has loaded:

```js
featherstat('track', 'purchase', { sku: 'A-12', plan: 'pro' }, 49)
```

The parts are the name, the properties and an optional number. After the script
has loaded you can also write `featherstat.track('purchase', { sku: 'A-12' }, 49)`.

Choose names in one style, for example `signup_click` and `purchase`. Do not put
email addresses or names of people in properties.

## Say who is signed in

```js
featherstat.identify('u_9f2c41')
```

Use an id that means nothing outside your system, never an email address. The id
is kept in memory only, so call it on every page load while the person is signed
in. You need it for questions that go over several days, because the anonymous
visitor id changes every day.

## See the events

Open **Events**. Type a filter:

```
name:purchase props.plan:pro
```

## Build the funnel

1. Open **Funnels**.
2. Fill in the steps. Each one has a label and an event:

   | label | event | where |
   | --- | --- | --- |
   | Visited | `pageview` | |
   | Clicked sign up | `signup_click` | `props.place:hero` |
   | Bought | `purchase` | |

3. Choose the **conversion window**: how long a person may take from the first
   step to the last.
4. Choose **counted by**. Use **Visitor** for things that happen on one day. Use
   **Signed-in user** for anything longer.
5. **Break down by** country, device or traffic source to see who gets stuck.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/funnel-light.webp">
  <img src="../images/funnel-dark.webp" alt="A funnel with four steps, the share of people who continue and the median time between steps">
</picture>

Press **Save to dashboard** to keep it.

## Ask the server for the same funnel

```sh
curl -s https://stats.example.com/api/funnel \
  -H "Authorization: Bearer $READ_KEY" -H 'Content-Type: application/json' \
  -d '{"from": 1766534400000, "to": 1767139200000, "window_ms": 86400000, "actor": "visitor",
       "steps": [{"label": "Visited", "filter": "name:pageview"},
                 {"label": "Clicked sign up", "filter": "name:signup_click"},
                 {"label": "Bought", "filter": "name:purchase"}]}'
```

Times are milliseconds. Make a key with the `read` scope in **Settings**, **API
keys**.

Next: [send data from your backend](04-backend.md)
