## What it does

Builds and runs one binary target. Arguments after `--` pass directly to the program.

With no target argument, `buri run` matches the whole repository and runs its single binary, or lists candidates if multiple binaries exist. `SIGINT`, `SIGTERM`, and `SIGHUP` forward to the child process; `buri run` waits for it to stop and exits with its status (or `128 + signal`).

Multi-output binaries prefer the host platform when supported, falling back to a page or script. Cross-platform native outputs build and then refuse to start:

```text
$ buri run //cmd/app --output=native/linux-x86_64
error: //cmd/app built its native/linux-x86_64 output, which is for another machine and cannot start on this one
```

A [repository platform](../build/platforms.md) entry runs when it has no `js` file and uses `fn(host: H): Result<(), Str>`. Entries invoked by a `js` file (such as a worker's `fetch`) cannot start directly:

```text
$ buri run //cmd/site
error: //cmd/site builds `fetch` for `//platform/cloudflare_worker`, and its `js` file calls it, so there is nothing to start [entry-not-runnable]
```

## A page is served

Outputs whose platform ships `index.html` (such as `web`, or a [repository platform](../build/platforms.md) listing `index.html` in `assets`) build and serve on a local port with `Cache-Control: no-store`:

```text
$ buri run //apps/design
serving //apps/design on http://127.0.0.1:4000/
```

Paths whose last segment has no dot fall back to `index.html` for client-side routing (`web.route(ctx)`). Paths whose last segment contains a dot resolve as files and return 404 when missing, so keep dots out of the last segment of deep links.

Pass `--port` to pick a port (`--port=0` chooses any free port); occupied ports fail instead of switching. `--watch` rebuilds on declared input changes using the same 150 ms loop as [`buri test`](./test.md#watching) and updates the served directory in place. Failed rebuilds print diagnostics and keep serving the last working build. Both `--port` and `--watch` are refused for non-page binaries. Interrupting once during a watch rebuild finishes the build before exiting (`128 + signal`); interrupting twice exits immediately.

`buri run` serves the platform's static `index.html`, rather than a worker-rendered document. Pages calling `web.resume` need a real worker or direct mounting during development.

## Authority

`buri run` executes outside the build graph with real filesystem and environment access. The context your entry builds still bounds what the program can do.
