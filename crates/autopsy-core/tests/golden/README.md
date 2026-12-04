# Golden files

`shop-outage.json` and `big-outage.json` hold what the engine said about the two
shipped sample incidents (`web/public/samples/*.autopsy`) on 2026-11-26, from
the engine at commit `ccecb67`, BEFORE spec 07 (several culprits) changed it:

- `report`: the full `analyze` report.
- `claims`: the claim results for each shipped postmortem (`honest`,
  `tampered`, `wording-lie`).

They were written by `autopsy-recorder analyze FILE [--postmortem FILE] --json`.
The commit named above is from before a history rewrite and no longer exists.

`complex-outage.md` is the Markdown export (spec 11) of the `complex-outage` sample with
its honest postmortem. `tests/markdown.rs` and the recorder's `tests/cli_markdown.rs` both
require the same bytes, so the engine function and the command line cannot drift apart.

`tests/golden.rs` requires today's engine to reproduce them, ignoring the
fields specs 07 and 09 add (`sites`, `judgement`, and `touches`, `explains` and
`evidence` on each ranked change). That is the proof that incidents with one culprit keep their exact
old answers.

**Do not regenerate these files to make a test pass.** Change them only when
the old behaviour is meant to change, the change is reviewed, and the
reason is given in the commit message.
