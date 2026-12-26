# Build a dashboard

Five dashboards are there from the start: Web overview, Events and engagement,
Services, Infrastructure, and Featherstat itself. Here you build your own.

## Create it

Open **Dashboards**, press **New dashboard**, give it a title such as `Shop`, and
press **Create**.

## Add a chart

Press **Add widget** and choose **Time series**.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/widget-light.webp">
  <img src="../images/widget-dark.webp" alt="The widget editor: preview at the top, then ten kinds of widget, then the question as a sentence">
</picture>

The question is a sentence. Click its parts:

1. **Show the number of**: choose `purchase`.
2. **+ split by**: choose `country`.
3. **over**: the time range. Leave it on the dashboard's own range.
4. **as**: a line chart.

The preview changes while you do this. Give it a title and press **Add to
dashboard**.

## Add a rate

A rate is one number divided by another, for example the share of requests that
fail:

1. Add a **Value** widget.
2. Switch the question to **Advanced**.
3. Series `a`: count, from Requests.
4. Series `b`: count, from Requests, where `status:>=500`.
5. **+ Formula**: `b / a * 100`.
6. Set the unit to `%`.

## Filters

The same filter language works everywhere:

```
country:(DE OR FR)              one of these
-device:mobile                  not this
path:/blog/*                    starts with
status:>=500 duration_ms:>250   numbers
props.plan:pro                  your own property
```

[The full filter language](../API.md#2-the-filter-language)

## A variable for the whole dashboard

Press **Variable**, call it `country` and choose the field `country`. A menu
appears at the top of the dashboard. Write `country:$country` in the filter of a
widget, and the widget follows the menu.

## Ask with SQL

For anything the editor cannot say, open **SQL**. It can only read.

```sql
select country, count(*) as orders, sum(value) as total
from events
where name = 'purchase' and ts >= $from and ts < $to
group by 1 order by 3 desc
```

`$from` and `$to` follow the time range at the top of the page.

## Save it

Press **Save**. Every widget shows how many milliseconds its answer took. Grey is
under 10 ms, amber is over. A question that is always amber usually reads raw
rows: [this page](../HOW-IT-IS-FAST.md) explains why.

Next: [alerts and uptime checks](06-alerts-and-uptime.md)
