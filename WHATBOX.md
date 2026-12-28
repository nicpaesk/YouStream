# YouStream on Whatbox

One static Linux x86-64 executable serves the add-on, configuration page, assets, profiles and cache. It runs in your home directory with no root access, containers, Node.js, external database or Rust installation. You need a YouTube Data API v3 key for your own profile. A TMDB key is optional. Playback still uses YouTube IDs and external links directly. Video files never pass through the server.

## First install

1. SSH into your Whatbox account. Check that `uname -m` prints `x86_64`. Create a private directory.

   ```sh
   umask 077
   mkdir -p "$HOME/youstream"
   chmod 700 "$HOME/youstream"
   cd "$HOME/youstream"
   ```

2. Upload `youstream-linux-x86_64.tar.gz` and `youstream-linux-x86_64.tar.gz.sha256` to that directory. You can also obtain both files by unzipping the artifact of a successful [Rust for Whatbox workflow](https://github.com/nicpaesk/YouStream/actions/workflows/rust.yml). Run these commands in the directory.

   ```sh
   sha256sum -c youstream-linux-x86_64.tar.gz.sha256 &&
     tar -xzf youstream-linux-x86_64.tar.gz &&
     chmod 700 youstream &&
     ./youstream --version
   ./youstream --init
   ```

   Run `--init` only for a new instance. It creates a mode-600 `.env` and refuses to replace an existing file. **Keep the generated SECRET_KEY.** Back it up privately with the database.

3. Choose a free high port. The example uses `17001` so Elysium can keep `17000`. In Whatbox, use **Manage Links → Add a custom app** with application name `youstream` and the same port. [Whatbox Managed Links](https://whatbox.ca/wiki/Managed_Links) supplies the HTTPS address. Edit `.env` with `nano .env` or another editor. Set these three values, replacing the example origin with the one shown for your app. Omit the trailing slash and paths such as `/configure`.

   ```dotenv
   HOST=127.0.0.1
   PORT=17001
   PUBLIC_BASE_URL=https://youstream.example.box.ca
   ```

4. Start the server and check it. The screen session continues after SSH logout.

   ```sh
   cd "$HOME/youstream"
   screen -dmS youstream ./youstream
   sleep 1
   curl -fsS http://127.0.0.1:17001/health
   ```

   Expect `"ok":true`. If it fails, run `screen -ls` and start `./youstream` in the foreground to see any error. An occupied port needs changing in both `.env` and Managed Links. If the local check succeeds but the public one fails, verify the custom app's port and HTTPS hostname.

5. Visit `https://your-managed-host/health`, then `/configure` on that host. Enable **YouTube Data API v3** in your [Google Cloud project](https://console.cloud.google.com/apis/library/youtube.googleapis.com) and create an [API key](https://console.cloud.google.com/apis/credentials) restricted to that API. Website referrer restrictions prevent server-side use. Enter the key on the HTTPS page, choose your options, and **create a password-protected profile**. Keep the profile ID and password. Install its private manifest link in Stremio, Nuvio or AIOStreams. Anyone with the link can spend that profile's quota.

6. For a private instance, once all desired profiles exist, set `ALLOW_REGISTRATION=false` in `.env`. This closes signups and disables inline JSON links that carry keys. Existing profile URLs and sign-in still work. Restart by running `screen -r youstream`, pressing **Ctrl+C** and repeating step 4. To detach without stopping, press **Ctrl+A**, then **D**. Start the service again after a slot reboot, or use your own user startup task.

## Upgrading or switching from Node

Use a single running instance per database. Stop the old process and back up the entire database directory and the original settings, including the secret. To switch from Node, use the same SQLite `DATABASE_URL`, `SECRET_KEY`, public hostname and port. Set the Rust `PUBLIC_BASE_URL` explicitly. Skip `--init` if you have those settings. For an update, verify the archive, stop the old binary, unpack the new one and start it in the same directory. The archive contains no user data. Keep the previous binary or Node checkout for rollback.

Both runtimes can read the original SQLite profiles, install tokens and session cookies with the standard scrypt parameters. The Rust cache uses its own encrypted table and starts empty on the first switch. It leaves Node's cache alone. After stopping Rust you can start Node with the original settings. PostgreSQL, Redis, file cache backends, custom session durations and profile pruning remain Node options. The Rust server is intended for private hosting on one machine.

## Performance and privacy

- The server binds to loopback by default and uses the configured HTTPS origin for install links and cookie security. Keep request paths, tokens and credentials out of access logs. The add-on itself never prints search URLs or provider keys.
- Axum and Tokio serve requests. A shared Rustls HTTP client reuses connections and requests only the YouTube fields needed for each job. Matching searches fetch up to 50 video IDs and retrieve their details in one batch. Concurrent identical requests share work. The server keeps successful responses serialized for up to five minutes. Profile edits and link rotation invalidate those responses.
- `CACHE_MEMORY_MB=32` budgets provider data by estimated weight. Serialized replies use an additional quarter of that budget. Other allocations, optional indexes and password hashing are separate. At most two password calculations run at once. `CACHE_DATABASE_MB=256` is the target for encrypted cache payloads, excluding SQLite overhead. Set it to zero to disable the disk cache. SQLite still stores profiles.
- Default freshness is 24 hours for searches, 3 hours for releases within 30 days and 3 days for metadata. If the provider fails, saved results can be used for up to 7 additional days, capped at 30 days total. Override with `CACHE_SEARCH_TTL`, `CACHE_SEARCH_RECENT_TTL`, `CACHE_RECENT_DAYS`, `CACHE_METADATA_TTL` and `CACHE_STALE_TTL`. Durations accept `s`, `m`, `h` and `d`. Search results and cooldowns are scoped by a fingerprint of the YouTube key.
- `SEARCH_SETTLE_MS=350` applies only to uncached interactive YouTube searches. Slower typists can raise it to 1000 or more to save quota. Title and episode lookups have no typing delay.
- With `PARALLEL_MOVIE_SEARCH=true`, older IMDb movies with a known Cinemeta name, year and runtime can start a single long-video search alongside TMDB. Matching still checks all returned runtimes, credits and aliases. If a conflicting TMDB cut would have broadened the search to shorter videos, those candidates can be missed. Set it to `false` to wait for all metadata before choosing the length filter. The explain route shows the actual filter used.
- `IMDB_DATASETS` and `ANIME_DATASET` default to `off` to avoid large downloads and index allocations. Set them to `on` to enable daily IMDb film runtimes and weekly anime alternate names and ID mappings. AniDB needs the anime index. Other sources work while it loads. Dataset files live beside the SQLite database. Only enable data sources you have permission to use.
- Other supported settings include `TMDB_API_KEY`, `TVDB_API_KEY`, `TVDB_PIN`, `CONTACT`, `BLOCKED_VIDEOS`, `BLOCKED_CHANNELS`, `STREAM_CACHE_MAX_AGE`, `STREAM_CACHE_MAX_AGE_EMPTY` and optional `CACHE_ADMIN_TOKEN`. When the latter is set, send it as a bearer token to `GET /admin/cache` for aggregate counters or `DELETE /admin/cache/{namespace}` to clear one namespace or `all`.
- Rust handles the network, metadata, candidate filtering, storage, authentication and response caching. The binary embeds QuickJS to run the same final matching rules, template formatter and configuration UI as the Node add-on. The interpreter receives data through JSON and has no filesystem or network bindings.

## Build from source

On a Linux build machine use stable Rust, a C compiler, musl-tools, Node 24 and standard shell utilities. Node is used at build time to bundle the site and rules. To build for the current host use `cargo build --locked --release`. For the Whatbox archive run the following at the repository root.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --locked --release --target x86_64-unknown-linux-musl
sh scripts/package-rust.sh
node --test scripts/smoke-rust.mjs
```

The archive and checksum are in `target/dist/`. The comparison suite uses an isolated fixture build. It requires a loopback mock, has a distinct version string, and the packaging script rejects it.

```sh
npm ci
npm run test:coverage -- --runInBand
cargo fmt --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo clippy --locked --release --all-targets --features loopback-fixtures -- -D warnings
cargo test --locked --release
cargo build --locked --release --features loopback-fixtures
cp target/release/youstream target/release/youstream-fixtures
node --test scripts/verify-rust.mjs
TRIALS=15 DELAY_MS=40 REQUESTS=200 node scripts/bench-rust.mjs
```

Use `NODE_ROOT` to compare with a separate Node checkout containing its dependencies. Use `RUST_FIXTURE_BIN` to select the static fixture executable.
