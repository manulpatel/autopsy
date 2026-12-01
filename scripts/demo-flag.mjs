#!/usr/bin/env node
// Switch OpenTelemetry Demo failure flags from the command line.
//
//   node scripts/demo-flag.mjs list
//   node scripts/demo-flag.mjs set paymentFailure 50%
//   node scripts/demo-flag.mjs set paymentFailure off
//   node scripts/demo-flag.mjs reset            (every flag back to "off")
//
// Add --post http://127.0.0.1:4318 to also tell the recorder about the change
// (POST /changes), with the services from otel-demo-config/flag-services.json.
// To record that a change undoes an earlier one, add --reverts chg-1 (the id
// the recorder printed for the earlier change). This is the manual bridge until
// the recorder reads the flag file itself (spec 08).
//
// The demo's flag service (flagd) reads one JSON file,
// opentelemetry-demo/src/flagd/demo.flagd.json, and reloads it when it changes.
// This script edits that file. It refuses a flag or variant that does not exist,
// so a typo cannot silently do nothing. Set FLAGD_FILE to use another path.
// It prints the time of the change in Unix seconds: write it in your notes, the
// recorder's flag watcher (spec 08) and the evaluation compare against it.
//
// No dependencies. The file is rewritten in place (not renamed) because it is
// shared with the containers through a Docker bind mount.
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const SERVICES_FILE = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'otel-demo-config', 'flag-services.json');

const here = path.dirname(fileURLToPath(import.meta.url));
const REAL_FILE = path.join(here, '..', 'opentelemetry-demo', 'src', 'flagd', 'demo.flagd.json');
const FILE = process.env.FLAGD_FILE ?? REAL_FILE;
// A leftover FLAGD_FILE in a shell once pointed `reset` at a deleted temp file: the reset
// failed, the demo kept a fault switched on, and later measurements were contaminated.
// Say so every time the override is in use, so it cannot hide.
if (process.env.FLAGD_FILE && path.resolve(process.env.FLAGD_FILE) !== path.resolve(REAL_FILE)) {
  console.error(`note: FLAGD_FILE is set, so this edits ${FILE} and NOT the demo's real flag file`);
}

function load() {
  const text = readFileSync(FILE, 'utf8');
  const doc = JSON.parse(text);
  if (!doc.flags || typeof doc.flags !== 'object') throw new Error(`${FILE} has no "flags" object`);
  return doc;
}

function save(doc) {
  writeFileSync(FILE, JSON.stringify(doc, null, 2) + '\n');
}

/** Pure: return a copy of `doc` with flag `key` set to `variant`, or throw a clear error. */
export function withVariant(doc, key, variant) {
  const flag = doc.flags[key];
  if (!flag) throw new Error(`no flag "${key}". Known: ${Object.keys(doc.flags).sort().join(', ')}`);
  if (!(variant in flag.variants)) {
    throw new Error(`flag "${key}" has no variant "${variant}". Variants: ${Object.keys(flag.variants).join(', ')}`);
  }
  const copy = structuredClone(doc);
  copy.flags[key].defaultVariant = variant;
  setTargetingThen(copy.flags[key], variant);
  return copy;
}
/**
 * Pure: a flag with a rule of the form {"if": [condition, THEN, ELSE]} (productCatalogFailure) is
 * decided by THEN for the matching requests and ignores defaultVariant. Found on 2026-12-01: with
 * only defaultVariant edited the flag never turned on, and two scenarios recorded no fault at all.
 * So THEN follows the variant too (defaultVariant stays in step, which is what the recorder's
 * flag watcher reads).
 */
export function setTargetingThen(flag, variant) {
  const rule = flag.targeting?.if;
  if (Array.isArray(rule) && rule.length === 3 && variant in flag.variants) rule[1] = variant;
}

/** Pure: every flag back to "off" where it has such a variant. */
export function allOff(doc) {
  const copy = structuredClone(doc);
  for (const flag of Object.values(copy.flags)) {
    if ('off' in flag.variants) {
      flag.defaultVariant = 'off';
      setTargetingThen(flag, 'off');
    }
  }
  return copy;
}

/** Pure: pick `--name value` out of the arguments; returns [value, rest]. */
export function takeOption(args, name) {
  const i = args.indexOf(name);
  if (i === -1) return [undefined, args];
  if (i + 1 >= args.length) throw new Error(`${name} needs a value`);
  return [args[i + 1], [...args.slice(0, i), ...args.slice(i + 2)]];
}

async function tellRecorder(url, key, from, to, reverts) {
  const map = JSON.parse(readFileSync(SERVICES_FILE, 'utf8'));
  const services = map[key];
  if (!Array.isArray(services) || services.length === 0) {
    throw new Error(`no services for "${key}" in ${SERVICES_FILE}`);
  }
  const body = { services, kind: 'feature_flag', description: `${key}: ${from} -> ${to}` };
  if (reverts) body.reverts = reverts;
  const response = await fetch(new URL('/changes', url), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(5000),
  });
  const text = await response.text();
  if (!response.ok) throw new Error(`recorder answered ${response.status}: ${text}`);
  const event = JSON.parse(text);
  console.log(`recorder: recorded ${event.id} at ${event.at_unix_secs} on ${services.join(', ')}`);
}

async function main(argv) {
  let args = argv;
  let post, reverts;
  [post, args] = takeOption(args, '--post');
  [reverts, args] = takeOption(args, '--reverts');
  const [command, key, variant] = args;
  const doc = load();
  if (command === 'list') {
    for (const [name, flag] of Object.entries(doc.flags).sort(([a], [b]) => a.localeCompare(b))) {
      const mark = flag.defaultVariant === 'off' ? ' ' : '*';
      console.log(`${mark} ${name.padEnd(30)} ${String(flag.defaultVariant).padEnd(8)} [${Object.keys(flag.variants).join(' ')}]`);
    }
    console.log('\n* = switched on');
    return;
  }
  if (command === 'set' && key && variant) {
    const next = withVariant(doc, key, variant);
    const from = doc.flags[key].defaultVariant;
    save(next);
    console.log(`${Math.floor(Date.now() / 1000)} ${key}: ${from} -> ${variant}`);
    if (post) {
      try {
        await tellRecorder(post, key, from, variant, reverts);
      } catch (error) {
        throw new Error(`the flag file WAS changed, but the recorder was NOT told: ${error.message}`);
      }
    }
    return;
  }
  if (command === 'reset') {
    if (post) throw new Error('reset changes many flags; use set for each flag so each change is recorded');
    save(allOff(doc));
    console.log(`${Math.floor(Date.now() / 1000)} all flags -> off`);
    return;
  }
  console.error('usage: demo-flag.mjs list | set <flag> <variant> [--post URL] [--reverts ID] | reset');
  process.exit(2);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    await main(process.argv.slice(2));
  } catch (error) {
    console.error(`error: ${error.message}`);
    process.exit(1);
  }
}
