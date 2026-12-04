# Security

## What listens, and where
| Part | Network | Notes |
|---|---|---|
| `autopsy-recorder record` | HTTP on `127.0.0.1:4318` by default | No authentication. A non-loopback `--listen` address prints a warning. |
| `autopsy-recorder mcp` | None | Talks over stdin/stdout to the agent that started it. Reads the one bundle it is given. Writes no files, starts no processes. |
| `autopsy-recorder analyze`, `attach` | None | Read a bundle; `attach` writes one output file. |
| Web viewer | None after load | Static files. A Content-Security-Policy limits it to its own files (`default-src 'none'`, `connect-src 'self' blob:`, no forms, no base URL). It allows `wasm-unsafe-eval` (browsers need it to run the WebAssembly engine), inline styles (`style-src 'self' 'unsafe-inline'`) and `data:`/`blob:` images. |

There is no database, no API key, no account and no server-side session anywhere.

## Recorder
- Loopback default. Do not expose it to a network you do not control: anyone who can reach the port can send spans and change events.
- `POST /changes` and `POST /snapshot` accept only `application/json`, so a web page cannot forge them with a plain form post (that needs a CORS preflight the recorder never grants).
- On a loopback address the recorder also checks the `Host` header (`localhost`, `127.0.0.1`, `[::1]`, `host.docker.internal`) and answers 403 otherwise. This closes DNS rebinding, where an attacker's domain is pointed at `127.0.0.1`.
- Snapshot file names are built from `--out`; a request never supplies a path. At most a fixed number of snapshots is written.
- Every structure that grows with traffic has a cap (see `docs/ARCHITECTURE.md`). Request bodies are limited as sent and after gunzip (`Read::take(limit + 1)`), so a gzip bomb is refused before it is inflated.
- No `unsafe` code (forbidden at the workspace level). No `unwrap`/`expect` outside tests.

## Bundles and the viewer
- A `.autopsy` file is decompressed with a hard limit (64 MiB) and fully validated before use. Text from a bundle or an AI postmortem is rendered by React as text (no `innerHTML`) and escaped in Markdown export.
- A bundle holds aggregates, service names, change descriptions, versions and a few example trace ids. It holds no span attributes, request bodies or user data. Change descriptions are free text typed by whoever records them: review them before sharing a bundle.
- The viewer builds no links to tracing tools or local addresses; example trace ids are plain text. The only outside links are the project links set at build time (`web/src/links.ts`), and only `https` ones are shown.

## Supply chain
Dependencies are pinned by `Cargo.lock` and `web/package-lock.json`. Every GitHub Action is pinned to a full commit SHA (the repository requires it), and Dependabot proposes updates.
- `ci.yml` runs with `contents: read`.
- `deploy.yml` has two jobs. `build` (`contents: read`, no secrets) builds and tests the site. `deploy` has no repository permissions; it runs in the `production` environment, which holds the Cloudflare token (the README asks for Pages edit only, with an end date), downloads the built site and uploads it. It checks out no code.

## Reporting a problem
Use GitHub's private vulnerability reporting on this repository (Security tab), not a public issue.
