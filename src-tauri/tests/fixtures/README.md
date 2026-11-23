# Tool output fixtures

Real NDJSON output from the pinned tools, recorded on 2026-11-23 for the adapter parsers and tests (PRD §9.6, §17). Never recorded against a real third-party target: only the IANA example domains, public CDN names for DNS lookups, and a local HTTP server on 127.0.0.1.

| File | Command (plus `-duc -nc`) | Shows |
|---|---|---|
| `subfinder/enum-1.17.0.ndjson` | `subfinder -silent -json -cs -pc <empty> -max-time 1`, stdin `example.com` (first 150 of 25,521 lines) | `{host, input, sources[]}` per line |
| `dnsx/resolve-1.3.1.ndjson` | `dnsx -silent -json -a -aaaa -cname -resp -or -r 1.1.1.1,8.8.8.8` | `cname` is the **full chain** in order (Q11); hosts that do not resolve are absent from the output |
| `dnsx/wildcard-probe-1.3.1.ndjson` | 3 random labels under `github.io` | Random labels all answer with the same A set: how Reconio detects wildcard DNS |
| `dnsx/drift.ndjson` | hand-made | A broken line, a line that is not JSON, and an unknown field (RUN-16 counters) |
| `httpx/probe-1.12.0.ndjson` | `httpx -silent -json -sc -title -server -td -ct -cl -rt -ip -cdn -location -ob` against 127.0.0.1 | 200, 301 with `location`, 404 |
| `httpx/probe-ports-1.12.0.ndjson` | same, `-probe -p 18081,18099` | Failed probes: `failed:true` with an `error` string |
| `httpx/probe-hostname-1.12.0.ndjson` | same, `-probe -p 80,443`, stdin `example.com` | `host` is the hostname, `host_ip` the IP; `cdn`, `cdn_name`, `cdn_type`; `url` keeps `:80`/`:443` |
