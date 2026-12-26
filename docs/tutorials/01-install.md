# Install and create the first admin

At the end of this page you have a running server, your own account, a project
and a key for your website.

There is no release to download yet. You build Featherstat from a clone, either
with Docker or with Rust.

## Get the code

```sh
git clone https://github.com/featherstat/featherstat
cd featherstat
```

## Option A: Docker

You need Docker with Compose. The first build compiles the server, so it takes a
while.

```sh
docker compose up -d --build
docker compose logs featherstat
```

The log shows a **setup token**. Keep it for the next step. The data is in a
Docker volume, so it stays when the container is replaced.

## Option B: from source

You need Rust 1.88 or newer and Node 22.

```sh
cargo build --release
(cd web && npm ci && npm run build)
./target/release/featherstat serve
```

The data is in `data/featherstat.duckdb`. To use another file, put
`--db /path/to/file.duckdb` before `serve`.

## Set up the server

Open <http://localhost:7700>. Until setup is done, the server shows no data and
accepts no events.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/setup-light.webp">
  <img src="../images/setup-dark.webp" alt="The setup page with three parts: you, the first project and the first source">
</picture>

1. **You.** Your name, your email and a password of at least 10 characters. With
   Docker, or from another machine, the page also asks for the setup token.
2. **First project.** A project is one product. The **slug** is the short name
   stored with every row, for example `example-shop`. You cannot change it later.
3. **First source.** A source is one part of the product that sends data. Choose
   **Website**, call it `web`, and enter the domains it runs on. Add `localhost`
   if you want to test on your own machine.

Press **Create and show the key**. The next page shows the key of the source and
the script tag for your website. **The key is shown only once**, so copy the
script tag now. If you lose it, open **Projects** and use **Rotate key**.

## Without a browser

You can do the same from the command line, while the server is stopped:

```sh
F=./target/release/featherstat
$F user add --email you@example.com --role admin      # asks for a password
$F project add --name "Example shop"
$F source add --project example-shop --name web --type website --domain shop.example.com
```

The last command prints the key and the script tag.

## Look around with made-up data

An empty server is not much to look at. Demo mode needs no account and no key,
and it only answers on your own machine. Use another database file so the made-up
data does not mix with yours:

```sh
./target/release/featherstat --db data/demo.duckdb serve --demo --port 7701
node tools/simulate.mjs --url http://localhost:7701 --backfill 6h
```

Run the second command in another terminal, and open <http://localhost:7701>.

Next: [add the tracker to a website](02-website.md)
