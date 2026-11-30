#!/usr/bin/env node
// Run failure scenarios against the OpenTelemetry Demo and record each one.
//
//   node scripts/run-scenario.mjs list
//   node scripts/run-scenario.mjs run payment-50            (one scenario)
//   node scripts/run-scenario.mjs run no-fault payment-50   (several, in order)
//   node scripts/run-scenario.mjs run all
//   node scripts/run-scenario.mjs reanalyze /tmp/autopsy/runs/1     (same recordings, current engine)
//
// For each scenario this script:
//   1. checks the demo answers, the recorder port is free and every flag is off;
//   2. starts a fresh `autopsy-recorder record` and waits for live traffic;
//   3. applies each flag change at its time (through scripts/demo-flag.mjs, which
//      edits the flag file and tells the recorder, with the right revert link);
//   4. stops the recorder (same as Ctrl-C), analyses the bundle, and compares the
//      result with the `expected` block of scripts/scenarios.json, which was
//      written BEFORE any run and is not edited afterwards;
//   5. always puts every flag back to off, also when it fails or is interrupted.
//
// Set AUTOPSY_BIN to a copy of the recorder so a rebuild during a long run cannot change it.
// Results go to $SCENARIO_OUT (default /tmp/autopsy/scenarios): one .autopsy and one
// .result.json per scenario, and summary.md. Every run is kept; nothing is overwritten
// except the same scenario's earlier files, so rename them first to keep both.
// No dependencies. Needs: a built recorder (cargo build --release -p autopsy-recorder),
// the demo running with our layers (otel-demo-config/README.md), node 22.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync, appendFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.join(here, '..');
const BIN = process.env.AUTOPSY_BIN ?? path.join(ROOT, 'target', 'release', 'autopsy-recorder');
const FLAG = path.join(here, 'demo-flag.mjs');
const OUT = process.env.SCENARIO_OUT ?? '/tmp/autopsy/scenarios';
const RECORDER = 'http://127.0.0.1:4318';
const SHOP = 'http://localhost:8080/';
const MAX_LATE_S = 5; // a step later than this means the machine stalled: the run is not valid
const SETTLE_S = 30; // after traffic is seen, before the clock starts (lets a queue replay finish)

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const t0wall = Date.now();
const stamp = () => `[${String(Math.round((Date.now() - t0wall) / 1000)).padStart(5)}s]`;
const log = (...a) => console.log(stamp(), ...a);

async function getJson(url, ms = 4000) {
  const r = await fetch(url, { signal: AbortSignal.timeout(ms) });
  if (!r.ok) throw new Error(`${url} answered ${r.status}`);
  return r.json();
}

function flagCommand(args) {
  const r = spawnSync('node', [FLAG, ...args], { encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`demo-flag ${args.join(' ')} failed: ${(r.stderr || r.stdout).trim()}`);
  return r.stdout;
}

function allFlagsOff() {
  return !flagCommand(['list']).split('\n').some((l) => /^\* [a-zA-Z]/.test(l));
}

async function waitForTraffic() {
  let last = -1;
  for (let i = 0; i < 60; i++) {
    try {
      const s = await getJson(`${RECORDER}/status`);
      const n = s.aggregator.stats.spans_counted;
      if (n > 200 && n > last) return n;
      last = n;
    } catch { /* not up yet */ }
    await sleep(2000);
  }
  throw new Error('no traffic reached the recorder in 2 minutes (is the demo up, and our collector layer loaded?)');
}

async function portIsFree() {
  try { await getJson(`${RECORDER}/status`, 1500); return false; } catch { return true; }
}

const FLAG_FILE = path.join(ROOT, 'opentelemetry-demo', 'src', 'flagd', 'demo.flagd.json');
const FLAG_SERVICES = path.join(ROOT, 'otel-demo-config', 'flag-services.json');

function startRecorder(outFile, logFile) {
  // The recorder watches the demo's flag file itself, like it would in use: the runner
  // only edits the file and never tells the recorder what it did. Set NO_WATCH=1 to post
  // each change by hand instead (the older path).
  const args = ['record', '--out', outFile];
  if (!process.env.NO_WATCH) args.push('--flags', FLAG_FILE, '--flag-services', FLAG_SERVICES);
  const child = spawn(BIN, args, { stdio: ['ignore', 'pipe', 'pipe'] });
  child.stdout.on('data', (d) => appendFileSync(logFile, d));
  child.stderr.on('data', (d) => appendFileSync(logFile, d));
  child.exited = new Promise((res) => child.on('exit', (code) => res(code)));
  return child;
}

async function stopRecorder(child) {
  if (!child || child.exitCode !== null) return;
  child.kill('SIGINT'); // the same as Ctrl-C: drain the queue, then write the file
  await Promise.race([child.exited, sleep(30000)]);
}

/** Luhn checksum: the check digit every payment card number carries. */
export function luhnOk(digits) {
  let sum = 0;
  for (let i = 0; i < digits.length; i++) {
    let d = Number(digits[digits.length - 1 - i]);
    if (i % 2 === 1) { d *= 2; if (d > 9) d -= 9; }
    sum += d;
  }
  return digits.length >= 13 && digits.length <= 19 && sum % 10 === 0;
}

/**
 * Pure: card-number-looking strings in `text`. Two shapes only, so that ordinary
 * numbers in a bundle (counts, timestamps, hex trace ids) are not mistaken for cards:
 * digits in groups ("4432-8015-6152-0454"), or a QUOTED run of 13 to 19 digits
 * that passes the Luhn check. A bundle's numbers are not quoted.
 */
export function findCardNumbers(text) {
  const grouped = (text.match(/\b\d{4}[- ]\d{4}[- ]\d{4}[- ]\d{1,7}\b/g) ?? []);
  const quoted = [...text.matchAll(/"(\d{13,19})"/g)].map((m) => m[1]).filter(luhnOk);
  return [...grouped, ...quoted];
}

/**
 * Pure: stretches where the whole system stopped sending data (a bucket's total under a
 * quarter of the median), as [firstBucket, lastBucket, seconds]. A recording with such a
 * gap is not evidence about the system: the machine slept, the load generator stopped, or
 * the recorder was cut off. On 2026-11-30 a sleeping Mac made three recordings unusable and
 * one carry a 100 s hole in its "normal" period, and nothing noticed until the numbers were
 * read by hand.
 */
export function findGaps(totals) {
  if (totals.length === 0) return [];
  const sorted = [...totals].sort((a, b) => a - b);
  const median = sorted[Math.floor((sorted.length - 1) / 2)];
  const gaps = [];
  totals.forEach((total, i) => {
    if (total * 4 >= median) return;
    const last = gaps[gaps.length - 1];
    if (last && last[1] === i - 1) { last[1] = i; last[2] += 10; } else gaps.push([i, i, 10]);
  });
  // The leading sparse stretch is the warm-up the engine skips, and is not a gap.
  return gaps.filter(([first]) => first > 0).filter(([, , seconds]) => seconds >= 20);
}

/** Pure: per-bucket total requests from a decoded bundle. */
export function bucketTotals(bundle) {
  const start = bundle.window.start;
  const n = Math.max(0, Math.round((bundle.window.end - start) / 10));
  const totals = new Array(n).fill(0);
  for (const e of bundle.series) {
    const i = Math.round((e.bucket - start) / 10);
    if (i >= 0 && i < n) totals[i] += e.stats.count;
  }
  return totals;
}

/** Pure: compare the report with the expected block. Returns a list of checks. */
export function evaluate(expected, stepIds, report, bundleText) {
  const checks = [];
  const add = (name, expectedValue, actual, ok, note) => checks.push({ name, expected: expectedValue, actual, ok, note });
  const sites = report.sites.map((s) => s.service).sort();
  add('incident', expected.incident, report.incident_onset !== null, expected.incident === (report.incident_onset !== null));
  if (expected.sites) {
    const missing = expected.sites.filter((s) => !sites.includes(s));
    const extra = sites.filter((s) => !expected.sites.includes(s));
    add('sites found (recall)', expected.sites, sites, missing.length === 0, missing.length ? `missed: ${missing.join(', ')}` : undefined);
    add('no extra sites (precision)', [], extra, extra.length === 0, extra.length ? `false: ${extra.join(', ')}` : undefined);
  } else if (expected.incident === false) {
    add('no extra sites (precision)', [], sites, sites.length === 0, sites.length ? `false: ${sites.join(', ')}` : undefined);
  }
  if (expected.top_change_step !== undefined) {
    const want = stepIds[expected.top_change_step] ?? '(not recorded)';
    const got = report.ranking[0]?.change ?? '(none)';
    add('top change', want, got, want === got);
  }
  if (expected.revert) {
    const entry = report.ranking.find((r) => r.change === stepIds[0]);
    const got = entry ? entry.evidence.status : '(change not ranked)';
    add('revert evidence', expected.revert, got, got === expected.revert);
  }
  if (expected.steps !== undefined) {
    const got = report.sites[0]?.steps.length ?? 0;
    add('steps in first site', expected.steps, got, got === expected.steps);
  }
  if (expected.silent) {
    // A silent service is either a fault site (nothing upstream is failing) or a
    // consequence of a failing caller; both show as signal traffic_drop on the service.
    const got = (report.services ?? []).filter((s) => s.signal === 'traffic_drop').map((s) => s.service);
    const ok = expected.silent.every((s) => got.includes(s));
    add('silent services', expected.silent, got, ok, ok ? undefined : 'needs silence detection (spec 09 D3b)');
  }
  if (expected.signal) {
    const got = report.sites[0]?.signal ?? '(none)';
    add('signal', expected.signal, got, got === expected.signal);
  }
  if (expected.privacy) {
    const hits = [...findCardNumbers(bundleText), ...(bundleText.match(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g) ?? [])].slice(0, 5);
    add('privacy (no card number or email in bundle)', 'none', hits.length ? hits : 'none', hits.length === 0);
  }
  return checks;
}

async function runOne(name, scn) {
  mkdirSync(OUT, { recursive: true });
  const outFile = path.join(OUT, `${name}.autopsy`);
  const logFile = path.join(OUT, `${name}.recorder.log`);
  writeFileSync(logFile, '');
  log(`=== ${name}: ${scn.description}`);
  // 1. Preconditions.
  const shop = await fetch(SHOP, { signal: AbortSignal.timeout(8000) }).catch(() => null);
  if (!shop || !shop.ok) throw new Error(`the shop does not answer at ${SHOP}`);
  if (!(await portIsFree())) throw new Error('something already listens on 127.0.0.1:4318 (stop that recorder first)');
  if (process.env.FLAGD_FILE) throw new Error('FLAGD_FILE is set in this shell: the runner must edit the demo\'s real flag file. Unset it.');
  flagCommand(['reset']);
  if (!allFlagsOff()) throw new Error('could not switch every flag off');
  // 2. Record.
  const recorder = startRecorder(outFile, logFile);
  const stepIds = [];
  const applied = [];
  const lateSteps = [];
  try {
    for (let i = 0; i < 20 && (await portIsFree()); i++) await sleep(500);
    const seen = await waitForTraffic();
    log(`traffic reaches the recorder (${seen} spans); settling ${SETTLE_S}s`);
    await sleep(SETTLE_S * 1000);
    const start = Date.now();
    const elapsed = () => (Date.now() - start) / 1000;
    // 3. The scenario.
    for (const [index, step] of scn.steps.entries()) {
      const wait = step.at_s - elapsed();
      if (wait > 0) await sleep(wait * 1000);
      const late = elapsed() - step.at_s;
      if (late > MAX_LATE_S) lateSteps.push({ step: index, late_s: Math.round(late) });
      const args = ['set', step.flag, step.variant];
      if (process.env.NO_WATCH) {
        args.push('--post', RECORDER);
        if (step.reverts_step !== undefined) args.push('--reverts', stepIds[step.reverts_step]);
      }
      const out = flagCommand(args);
      const posted = /recorded (\S+) at (\d+)/.exec(out);
      const changedAt = Number(/^(\d+) /.exec(out)?.[1] ?? 0);
      if (process.env.NO_WATCH) {
        if (!posted) throw new Error(`the recorder did not confirm the change: ${out.trim()}`);
        stepIds[index] = posted[1];
      }
      applied.push({ step: index, id: posted?.[1] ?? null, at_unix_secs: changedAt, at_s: Math.round(elapsed()), flag: step.flag, variant: step.variant });
      log(`step ${index}: ${step.flag} -> ${step.variant}  (at t+${Math.round(elapsed())}s)`);
    }
    const rest = scn.total_s - elapsed();
    if (rest > 0) {
      log(`waiting ${Math.round(rest)}s more`);
      await sleep(rest * 1000);
    }
  } finally {
    await stopRecorder(recorder);
    try { flagCommand(['reset']); } catch (e) { log(`WARNING could not reset flags: ${e.message}`); }
  }
  // 4. Analyse and compare.
  if (!existsSync(outFile)) throw new Error(`the recorder wrote no file; see ${logFile}`);
  const analysis = spawnSync(BIN, ['analyze', outFile, '--json'], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  if (analysis.status !== 0) throw new Error(`analyze failed: ${analysis.stderr}`);
  const report = JSON.parse(analysis.stdout).report;
  const bundleText = gunzipSync(readFileSync(outFile)).toString('utf8');
  const decoded = JSON.parse(bundleText);
  const extra = [];
  if (!process.env.NO_WATCH) {
    // The recorder noticed every flip by itself. Match its changes to the steps by order
    // (steps are at least 20 s apart, and each one changes exactly one flag).
    const seen = decoded.changes
      .filter((c) => c.source === 'flag_watcher')
      .sort((a, b) => a.at_unix_secs - b.at_unix_secs || a.id.localeCompare(b.id));
    applied.forEach((a, i) => { a.id = seen[i]?.id ?? null; if (seen[i]) a.at_unix_secs = seen[i].at_unix_secs; stepIds[i] = a.id; });
    extra.push({
      name: 'watcher saw every flip',
      expected: scn.steps.length,
      actual: seen.length,
      ok: seen.length === scn.steps.length,
      note: seen.length === scn.steps.length ? undefined : 'the flag file was edited more often than the recorder noticed (or less)',
    });
    // The watcher infers the undo links by itself; they must be the ones the scenario means.
    const wanted = scn.steps.map((s) => (s.reverts_step === undefined ? null : stepIds[s.reverts_step]));
    const got = scn.steps.map((_, i) => seen[i]?.reverts ?? null);
    extra.push({
      name: 'watcher revert links',
      expected: wanted,
      actual: got,
      ok: JSON.stringify(wanted) === JSON.stringify(got),
    });
  }
  const checks = [...evaluate(scn.expected, stepIds, report, bundleText), ...extra];
  const gaps = findGaps(bucketTotals(decoded));
  const invalid = [
    ...gaps.map(([a, b, s]) => `no traffic for ${s} s (buckets ${a} to ${b})`),
    ...lateSteps.map((l) => `step ${l.step} ran ${l.late_s} s late`),
  ];
  const result = {
    valid: invalid.length === 0,
    invalid_reasons: invalid,
    scenario: name,
    description: scn.description,
    ran_at: new Date().toISOString(),
    steps: applied,
    expected: scn.expected,
    found: {
      incident_onset: report.incident_onset,
      window_buckets: (report.window.end - report.window.start) / 10,
      sites: report.sites.map((s) => ({ service: s.service, signal: s.signal, steps: s.steps.length, top_suspect: s.suspects[0]?.change ?? null })),
      root_candidates: report.root_candidates,
      top_change: report.ranking[0]?.change ?? null,
      not_judged: report.services.filter((s) => s.status === 'no_baseline').map((s) => s.service),
      notes: report.notes,
    },
    checks,
    passed: checks.filter((c) => c.ok).length,
    total: checks.length,
  };
  writeFileSync(path.join(OUT, `${name}.result.json`), JSON.stringify(result, null, 2));
  if (invalid.length) log(`INVALID RECORDING, do not score it: ${invalid.join('; ')}`);
  for (const c of checks) log(`${c.ok ? 'PASS' : 'MISS'}  ${c.name}: expected ${JSON.stringify(c.expected)}, got ${JSON.stringify(c.actual)}${c.note ? ` (${c.note})` : ''}`);
  log(`${name}: ${result.passed}/${result.total} checks passed${invalid.length ? ' (INVALID)' : ''}`);
  return result;
}

function summaryLine(r) {
  if (r.valid === false) return `| ${r.scenario} | INVALID | ${r.invalid_reasons.join('; ')} |`;
  return `| ${r.scenario} | ${r.passed}/${r.total} | ${r.checks.filter((c) => !c.ok).map((c) => `${c.name}${c.note ? ` (${c.note})` : ''}`).join('; ') || '-'} |`;
}

/**
 * Judge recordings that already exist with the CURRENT recorder binary. Same bundles,
 * same answer key, so a change to the engine is measured on real data and not on
 * memory. Reads <dir>/<name>.autopsy and <dir>/<name>.result.json (for the change ids).
 */
function reanalyze(dir, names, all) {
  const rows = [];
  for (const name of names) {
    const bundle = path.join(dir, `${name}.autopsy`);
    const stored = path.join(dir, `${name}.result.json`);
    if (!existsSync(bundle) || !existsSync(stored)) { console.log(`skip ${name}: no recording in ${dir}`); continue; }
    const before = JSON.parse(readFileSync(stored, 'utf8'));
    const stepIds = [];
    for (const s of before.steps ?? []) stepIds[s.step] = s.id;
    const analysis = spawnSync(BIN, ['analyze', bundle, '--json'], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
    if (analysis.status !== 0) { console.log(`ERROR ${name}: ${analysis.stderr}`); continue; }
    const report = JSON.parse(analysis.stdout).report;
    const bundleText = gunzipSync(readFileSync(bundle)).toString('utf8');
    const gaps = findGaps(bucketTotals(JSON.parse(bundleText)));
    if (gaps.length || before.valid === false) {
      console.log(`${name}: INVALID recording (${gaps.map(([a, b, s]) => `${s} s gap at buckets ${a}-${b}`).join(', ') || 'marked invalid when recorded'}), not scored`);
      rows.push(`| ${name} | ${before.passed}/${before.total} | INVALID | ${gaps.map(([, , s]) => `${s} s gap`).join(', ')} |`);
      continue;
    }
    const checks = evaluate(all[name].expected, stepIds, report, bundleText);
    const passed = checks.filter((c) => c.ok).length;
    mkdirSync(OUT, { recursive: true });
    writeFileSync(path.join(OUT, `${name}.reanalysis.json`), JSON.stringify({
      scenario: name, engine: BIN, ran_at: new Date().toISOString(),
      judgement: report.judgement ?? null,
      sites: report.sites.map((s) => ({ service: s.service, signal: s.signal, steps: s.steps.length })),
      checks, passed, total: checks.length,
    }, null, 2));
    console.log(`${name}: before ${before.passed}/${before.total}, now ${passed}/${checks.length}`);
    for (const c of checks) console.log(`   ${c.ok ? 'PASS' : 'MISS'}  ${c.name}: expected ${JSON.stringify(c.expected)}, got ${JSON.stringify(c.actual)}${c.note ? ` (${c.note})` : ''}`);
    rows.push(`| ${name} | ${before.passed}/${before.total} | ${passed}/${checks.length} | ${checks.filter((c) => !c.ok).map((c) => c.name).join('; ') || '-'} |`);
  }
  const md = ['| scenario | before | now | still missing |', '|---|---|---|---|', ...rows, ''].join('\n');
  writeFileSync(path.join(OUT, 'reanalysis.md'), md);
  console.log('\n' + md);
}

async function main(argv) {
  const [command, ...names] = argv;
  const all = JSON.parse(readFileSync(path.join(here, 'scenarios.json'), 'utf8')).scenarios;
  if (command === 'list') {
    for (const [n, s] of Object.entries(all)) console.log(`${n.padEnd(22)} ${String(s.total_s).padStart(4)}s  ${s.description}`);
    return;
  }
  if (command === 'reanalyze') {
    const [dir, ...wanted] = names;
    if (!dir) { console.error('usage: run-scenario.mjs reanalyze <dir> [name...]'); process.exit(2); }
    const chosen = wanted.length ? wanted : Object.keys(all).filter((n) => existsSync(path.join(dir, `${n}.autopsy`)));
    reanalyze(dir, chosen, all);
    return;
  }
  if (command !== 'run' || names.length === 0) {
    console.error('usage: run-scenario.mjs list | run <name...|all> | reanalyze <dir> [name...]');
    process.exit(2);
  }
  const chosen = names[0] === 'all' ? Object.keys(all) : names;
  for (const n of chosen) if (!all[n]) throw new Error(`unknown scenario "${n}". Known: ${Object.keys(all).join(', ')}`);
  if (!existsSync(BIN)) throw new Error(`build the recorder first: cargo build --release -p autopsy-recorder (${BIN})`);
  mkdirSync(OUT, { recursive: true });
  const results = [];
  let interrupted = false;
  process.on('SIGINT', () => { interrupted = true; log('interrupted: finishing this scenario cleanly, then stopping'); });
  for (const [i, n] of chosen.entries()) {
    if (interrupted) break;
    try {
      results.push(await runOne(n, all[n]));
    } catch (error) {
      log(`ERROR in ${n}: ${error.message}`);
      results.push({ scenario: n, passed: 0, total: 1, checks: [{ name: 'run', ok: false, note: error.message }] });
    }
    if (i < chosen.length - 1 && !interrupted) await sleep(20000); // let the system settle between runs
  }
  const md = ['| scenario | passed | misses |', '|---|---|---|', ...results.map(summaryLine), ''].join('\n');
  writeFileSync(path.join(OUT, 'summary.md'), md);
  console.log('\n' + md);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).catch((e) => { console.error(`error: ${e.message}`); process.exit(1); });
}
