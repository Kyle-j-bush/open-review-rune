# 04. Background work, networking and data

Keep the UI thread free: run blocking work elsewhere, land answers in `poll`, persist small state safely.

Sources (Rune rev `0762f07`): `crates/rune-core/src/latest.rs`, `crates/rune-core/src/lib.rs:147`, `crates/rune-host/src/app/handle.rs`, `crates/rune-host/src/app/spec.rs`, `crates/rune-http/src/{client,message}.rs`, `crates/rune-json/src/{parser,cursor,writer}.rs`, plus a real app (`app/src/{client,state,viewed}.rs`).

Excerpts from `code/examples/04-background-work_*.rs`.

## The model

| Rule | Why |
|---|---|
| `view` and `poll` run on the UI thread and must not block. | A blocked UI thread freezes the window. |
| Blocking work (HTTP, disk, parsing) runs off-thread. | Use `Latest`, `AppHandle`, or your own thread. |
| Answers reach state only on the UI thread. | `poll` or an `AppHandle::update` closure. No locks around `State`. |
| A background thread wakes the loop after producing something. | Otherwise `poll` won't run until the next input. |

| Need | Use |
|---|---|
| One result for the newest input (search, fetch, refresh) | `Latest<T>` |
| A stream (SSE, file watcher, ticker) | Own thread + `mpsc` + `Waker` |
| Push state changes from any thread | `AppHandle::update` / `update_if` / `wake` |
| Save state to disk | Background writer, flush in `on_quit` |

## `Latest<T>`: newest request wins

Rule: `request` runs a closure off-thread; only the newest request's answer lands; `poll` collects it with `take()`.

```rust
fn refresh(s: &mut State) {
    // `request` always supersedes, even for the same URL: right for a Refresh button.
    s.fetch.request(s.url.clone(), fetch_items);
}

fn setup(s: &mut State, waker: rune::Waker) {
    s.fetch.set_waker(waker);
    refresh(s);
}
```

Full program: `04-background-work_fetch.rs`.

| Method | Does | Source |
|---|---|---|
| `Latest::default()` / `Latest::new(waker)` | Build without / with a waker. | `latest.rs:446` |
| `.debounce(Duration)` | Wait for a quiet interval before starting. Builder, call in `init`. | `latest.rs:492` |
| `set_waker(waker)` | Attach the waker from `AppSpec::setup`. Keeps pending state. | `latest.rs:502` |
| `request(input, work)` | Supersede older requests even for identical input. | `latest.rs:510` |
| `request_opt(input, work)` | Same, but `work` may return `None` (nothing lands, no wake). | `latest.rs:519` |
| `request_if_changed(&key, work)` | Skip unchanged keys. Safe to call from `poll`. | `latest.rs:547` |
| `take()` | The answer, once. | `latest.rs:659` |
| `is_pending()` | Waiting or running. False once landed, before `take`. | `latest.rs:673` |
| `has_ready()` | Landed and not yet taken. | `latest.rs:684` |
| `is_busy()` | Pending or landed-untaken. Use for loading UI. | `latest.rs:695` |
| `cancel()` | Drop everything; a running closure finishes but never lands. | `latest.rs:701` |

Facts from the source docs:
- `work` runs on a shared pool capped at four concurrent tasks (`latest.rs` module docs).
- Dropping a `Latest` cancels it. State outlives a closed window, so call `cancel()` from `App::on_close` if closing should stop requests.
- A panic in `work` lands nothing.

Pitfalls:
- A `Refresh` button needs `request`, not `request_if_changed` (an unchanged key is ignored).
- Draw "Loading" from `is_busy()`, not `is_pending()`: `is_pending` flips false a moment before `poll` takes the answer, so you flash stale content.
- Return `false` from `poll` when nothing changed, or an idle window redraws forever.

## Stale-answer guards

Rule: put the input into the answer, and compare in `poll`.

`Latest` already drops answers to superseded requests. The remaining hole is state the user changed that did not issue a new request (selection, tab, a different URL held elsewhere).

```rust
fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    let Some(answer) = s.fetch.take() else { return false };
    if answer.url != s.url {
        return false; // asked for a URL the user has since changed
    }
    s.load = match answer.result {
        Ok(items) => Load::Ready(items),
        Err(message) => Load::Failed(message),
    };
    true
}
```

For several independent results, use one `Latest` per kind of result, not one shared slot (a new request on a shared slot discards the other kind).

## Debounce and steady event streams

Rule: `debounce` suits typing; it is wrong for a refresh driven by a steady event stream.

```rust
results: Latest::default().debounce(Duration::from_millis(120)),
```

Each request restarts the quiet interval. Superseded queued work never starts; running work finishes but loses its answer (`latest.rs:16-31`). Steady requests can starve updates.

Coalesce events into a dirty flag. In `poll`, take and apply any answer first, then refresh only if dirty and `!is_busy()` (`latest.rs:695`).

## Heavy parsing belongs in the closure

Rule: do all expensive work (HTTP, JSON, diff parsing) inside the `Latest` closure; `poll` only assigns.

`T` must be `Send + 'static`. Copy out owned data before the local JSON document drops (see `rune-json` below).

## `AppHandle`: push from any thread

Rule: `app.handle()` gives a cloneable, `Send` handle; `update` closures run on the UI thread in call order.

```rust
let mut spec = AppSpec::without_init("AppHandle", (420.0, 300.0), view);
spec.poll = Some(poll);
let app = App::new(spec);
// Handle can be cloned and sent to threads; calls before `run` apply once it starts.
let handle = app.handle();
```

Full program: `04-background-work_handle.rs`.

| Call | Source |
|---|---|
| `App::handle()` | `crates/rune-host/src/app.rs:706` |
| `AppHandle::update(f)` | `handle.rs:260` |
| `AppHandle::update_if(f)` (return whether the view changed) | `handle.rs:272` |
| `AppHandle::wake()` | `handle.rs:39` |

Also: a `Latest` can use a handle as its waker: `Latest::new(Arc::new(move || handle.wake()))` (`latest.rs:446`).

Pitfall: `update_if` returning `false` after you changed state the view reads leaves the screen stale until the next change.

## Long-lived threads and streams

Rule: the thread owns a `Sender`, `State` owns the `Receiver`; after each send, call the waker; `poll` drains with `try_recv`.

```rust
for i in 0..60 {
    thread::sleep(Duration::from_millis(250));
    if stop.load(Ordering::Relaxed) {
        break;
    }
    if tx.send(format!("price tick {i}")).is_err() {
        break; // the receiver (app state) is gone
    }
    waker();
}
```

Full program: `04-background-work_stream.rs` (ticker) and `04-background-work_sse.rs` (HTTP stream).

`Waker` is defined at `crates/rune-core/src/lib.rs:147`.

Pitfalls:
- A watcher thread must stop when the app quits. Stop when `Sender::send` fails; for a blocking read loop, let the callback return `false` to break out.
- State outlives a closed window. If the thread should stop on close, also share an `Arc<AtomicBool>` and set it in `on_close`.
- Bound the channel work: `poll` should cap how much it keeps (the examples trim to the last N).

## rune-http

Rule: blocking HTTP/1.1 client, no redirects, no TLS unless you supply one. Call it only off-thread.

```rust
let config = ClientConfig::new().proxy(ProxyConfig::None).timeout(Some(Duration::from_secs(15)));
let client = Client::with_config(config);
let response = client.send(&Request::get(url.clone()).header("Accept", "application/json"))
    .map_err(|e| format!("Can't reach the server: {e}"))?;
if response.status() != 200 {
    return Err(format!("Server answered {}", response.status()));
}
let body = response.read_to_end_limited(1 << 20).map_err(|e| format!("Response cut off: {e}"))?;
let body = String::from_utf8(body).map_err(|_| "Response isn't text".to_owned())?;
```

| API | Source |
|---|---|
| `ClientConfig::new().connect_timeout / header_timeout / timeout(Option<Duration>)` | `client.rs:65-79` |
| Defaults: connect 30 s, header 60 s, total 60 s | `client.rs:22-29` |
| `Client::new()`, `Client::with_config(cfg)`, `Client::send(&Request)` | `client.rs:133-161` |
| `Request::get/post`, `.header(name, value)`, `.body(Vec<u8>)`, `.timeout(d)` | `message.rs:71-121` |
| `Response::status()`, `.header(name)`, `.read_to_end_limited(max)`, `.into_body()` | `message.rs:181-221` |

Facts and pitfalls:
- Non-2xx statuses are not errors, and redirects are not followed (`client.rs:158-160`). Check `status()`.
- HTTPS needs `.with_tls(Arc<dyn TlsConnector>)` or returns `Error::Tls` (`client.rs:143,169`).
- The total timeout covers connect, headers and body. `Request::timeout` overrides the client default (`client.rs:199-201`).
- Always use `read_to_end_limited`, never an unbounded read of a server body.
- `HTTP_PROXY`/`NO_PROXY` are read from the environment by default (`ProxyConfig::FromEnv`); loopback calls may route through a proxy unless `NO_PROXY` covers them.

### Server-sent events

Rule: read the body as lines; use the `ClientConfig` timeout as a lifetime and reconnect quietly.

```rust
fn read_stream(lifetime: Duration, mut on_event: impl FnMut(String) -> bool) {
    // No idle timeout exists: bound the whole connection, then the caller reconnects.
    let client = Client::with_config(ClientConfig::new().timeout(Some(lifetime)));
    let request = Request::get(URL).header("Accept", "text/event-stream");
    let Ok(response) = client.send(&request) else { return };
    if response.status() != 200 {
        return;
    }
    for line in BufReader::new(response.into_body()).lines() {
        let Ok(line) = line else { return };
        if let Some(data) = line.strip_prefix("data:")
            && !on_event(data.trim().to_owned())
        {
            return;
        }
    }
}
```

The default total timeout is 60 s. There is no separate idle timeout. `_sse.rs` reconnects after 5 minutes or a disconnect. It assumes trusted, bounded, single-line `data:` records; `lines()` alone does not bound memory.

### Secrets

- Implement `Debug` by hand for any struct holding a password or token, so `{:?}` and panics don't print it.
- For a trusted local service, require a numeric loopback IP and port. Use the returned origin and disable proxies (`ProxyConfig::None`).

```rust
fn local_origin(url: &str) -> Option<String> {
    let addr = url.strip_prefix("http://")?.parse::<std::net::SocketAddr>().ok()?;
    addr.ip().is_loopback().then(|| format!("http://{addr}"))
}
```

Loopback alone cannot authenticate the process listening on that port.

## rune-json

Rule: `parse` borrows the input and gives a tape; walk it with `Node` cursors; copy out owned data before the document drops.

```rust
let doc = rune_json::parse(&body).map_err(|e| format!("Bad JSON: {e}"))?;
let items = doc.root().get("items").and_then(|n| n.iter_array()).ok_or("No \"items\" array")?;
Ok(items.filter_map(|n| n.get("name")?.as_str().map(str::to_owned)).collect())
```

| API | Source |
|---|---|
| `parse(&str) -> Result<Document, JsonError>`, `parse_with(input, options)`, `parse_owned(input)` | `parser.rs:85,90,126` |
| `Node::get(key)`, `pointer("/a/b")`, `index(i)` | `cursor.rs:193, 208, 228` |
| `as_str`, `as_f64`, `as_u64`, `as_i64`, `as_bool` | `cursor.rs:115-160` |
| `iter_array()`, `iter_object()` | `cursor.rs:239, 255` |
| `Node::to_value()` (owned `Value`) | `cursor.rs:280` |
| `Value` enum with `get`, `as_array`, `as_str` | `value.rs:26` |
| `to_string(&Value)`, `to_string_pretty`, `JsonWriter` (streaming writer) | `writer.rs:435`, `writer.rs:38` |

Pitfalls:
- Field lookups return `Option`: chain with `?` and `and_then`.
- `as_str` borrows from the document: `.to_owned()` before sending across threads.
- Untrusted input: `ParseOptions` and `DEFAULT_MAX_DEPTH` bound nesting; pair that with `read_to_end_limited`.

## Persisting small state

Rule: never write on the UI thread; write a temp file, then rename; keep only the newest snapshot; flush in `on_quit`.

```rust
fn write_atomically(path: &Path, text: &str) {
    let tmp = path.with_extension("tmp");
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&tmp, text));
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        eprintln!("couldn't save {}: {e}", path.display());
    }
}
```

The writer thread holds `Mutex<Slot { pending: Option<String>, stop: bool }>` + `Condvar`. `save(snapshot)` replaces `pending` (newer replaces older, so rapid edits cost one write). `finish()` sets `stop`, wakes the thread and joins it.

```rust
fn on_quit(s: &mut State, _: &mut Tx) {
    if let Some(saver) = &mut s.saver {
        saver.finish();
    }
}
```

Full program: `04-background-work_persist.rs`. `App::on_quit` takes `fn(&mut S, &mut Tx)` (`crates/rune-host/src/app/hooks.rs:275` (`on_close`: `hooks.rs:254`)).

Pitfalls:
- A plain `std::fs::write` to the final path can leave a truncated file if the process dies mid-write; rename is atomic on the same filesystem, so keep the temp file in the same directory.
- Without `finish()` in `on_quit`, the last edit can be lost.
- Use a stable hash (not `DefaultHasher`) for anything stored on disk: std's hasher can change between Rust releases.
- A failed save should log, not crash and not block the UI.

## Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| Blocking call in `view` or `poll` | Window freezes | Move it into a `Latest` closure or a thread |
| Forgot `set_waker` in `setup` | Answer waits for another wake | Call `s.fetch.set_waker(waker)` in `setup` |
| Background thread sends but never calls the waker | Stream updates appear late | Call `waker()` or `handle.wake()` after each send |
| `poll` always returns `true` | CPU never idles | Return `true` only when something changed |
| `debounce` on a refresh driven by steady events | List never refreshes | Dirty flag + `request` only when `!is_busy()` |
| `request_if_changed` behind a Refresh button | Button does nothing | Use `request` |
| Loading UI uses `is_pending()` | Brief flash of stale content | Use `is_busy()` |
| Parsing in `poll` | Frame hitches on big payloads | Parse inside the `Latest` closure |
| Answer applied without checking its input | Old result shows for a new selection | Return the key in the answer; compare in `poll` |
| SSE read with no `timeout` | Thread hangs forever on a stalled server | `ClientConfig::timeout(Some(lifetime))` and reconnect |
| `https://` URL | `Error::Tls` | Supply `with_tls`, or use loopback `http://` |
| Thread ignores `send` errors | Zombie thread after quit | Return when `send` fails |
| Unbounded `read_to_end` on server data | Memory spike | `read_to_end_limited(max)` |
| `#[derive(Debug)]` on a struct with a password | Secret in logs | Hand-written `Debug` that omits it |
| Write to the final path directly | Truncated file after a crash | Temp file + rename |
| No flush in `on_quit` | Last change lost | `saver.finish()` in `on_quit` |

## Checklist

- [ ] No blocking call in `view`, `poll`, or event handlers.
- [ ] Every background producer wakes the loop (`Waker` or `AppHandle::wake`).
- [ ] `setup` attaches the waker; `poll` returns `false` when idle.
- [ ] Answers carry the input that requested them; `poll` compares it.
- [ ] Heavy parsing runs inside the work closure.
- [ ] Event-driven refreshes use dirty flags and `!is_busy()`, not `debounce`.
- [ ] HTTP bodies read with `read_to_end_limited`; every client has a `timeout`.
- [ ] Streams reconnect quietly and stop when `send` fails or the callback returns `false`.
- [ ] Secrets are absent from `Debug`; credentials go only to a validated loopback URL.
- [ ] State writes are atomic, on a background thread, and flushed in `on_quit`.
- [ ] Each snippet you copy was `cargo check`ed.
