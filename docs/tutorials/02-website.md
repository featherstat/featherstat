# Add the tracker to a website

You need the script tag from [the setup](01-install.md).

## Add the script tag

Put it in the `<head>` of every page. `stats.example.com` is the address of your
Featherstat server. For a first test on your own machine, use
`http://localhost:7700`.

```html
<script defer src="https://stats.example.com/t.js" data-site="example-shop" data-key="fs_ingest_..."></script>
```

The key in the tag is public. It can only add data, and only to this source. It
cannot read anything.

## Check that it works

1. Open your website in a normal browser window.
2. In Featherstat, open **Live**. Your visit is there after a second or two.
3. Click to another page. The count of pageviews goes up.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/live-light.webp">
  <img src="../images/live-dark.webp" alt="The Live page with visitors online and their pages">
</picture>

## If nothing arrives

Open the network panel of your browser and look for a request to `/e`.

| what you see | what it means |
| --- | --- |
| no request to `/e` | the script did not load, or an ad blocker stopped it |
| `401` | the key is wrong or missing |
| `503` | the server is not set up yet, or it cannot write |
| `202` with `"dropped":"origin_not_allowed"` | the domain of the page is not in the source's allowed domains |
| `202` with `"dropped":"bot"` | the browser looks automated. Headless browsers and crawlers are not counted |
| `202` with `"dropped":"opt_out"` | the browser sends Global Privacy Control, which is respected by default |

## What is counted

These need no extra code:

- pageviews, also in single-page apps that change the address without a reload
- engaged time and scroll depth
- clicks on links to other sites
- JavaScript errors
- web vitals, such as how long the largest element took to appear

The script sets no cookie and stores nothing in the browser. A visitor is
recognised for one day, then gets a new id.

## Leave pages out

```html
<script defer src="https://stats.example.com/t.js" data-site="example-shop" data-key="fs_ingest_..."
        data-exclude="/admin/*,/internal/*"></script>
```

All options are in [the tracker's own page](../../tracker/README.md).

Next: [track events and build a funnel](03-events-and-funnels.md)
