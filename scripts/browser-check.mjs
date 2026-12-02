// Browser check for the viewer: drives headless Chrome through the DevTools
// protocol. No npm packages needed (Node 22 has a built-in WebSocket).
//
// Before running it: build the site (cd web; npm run build) and serve it with
// `vite preview` on port 4173 (BASE_URL env var overrides the address).
//   node scripts/browser-check.mjs      (screenshots go to $OUT, default /tmp/autopsy-check)
//
// It opens the wording-lie sample, edits the postmortem JSON, opens the complex
// sample, checks the Markdown export (copy button, download link, clipboard),
// and prints what the page shows. It exits non-zero if an expectation fails.
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';

const OUT = process.env.OUT ?? '/tmp/autopsy-check';
const BASE_URL = process.env.BASE_URL ?? 'http://localhost:4173/';
const CHROME = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const PORT = 9333;
mkdirSync(OUT, { recursive: true });

const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${OUT}/profile`,
  '--window-size=1280,1900', '--no-first-run', '--disable-gpu', 'about:blank',
], { stdio: 'ignore' });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function getTarget() {
  for (let i = 0; i < 50; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
      const page = list.find((t) => t.type === 'page');
      if (page) return page;
    } catch { /* Chrome is not up yet */ }
    await sleep(200);
  }
  throw new Error('Chrome did not start');
}

const target = await getTarget();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0;
const pending = new Map();
const problems = [];
const requests = [];
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
  if (msg.method === 'Network.requestWillBeSent') requests.push(msg.params.request.url);
  if (msg.method === 'Runtime.exceptionThrown') {
    problems.push(JSON.stringify(msg.params.exceptionDetails.exception?.description ?? msg.params.exceptionDetails.text));
  }
  if (msg.method === 'Runtime.consoleAPICalled' && ['error', 'warning'].includes(msg.params.type)) {
    problems.push(`console.${msg.params.type}: ${msg.params.args.map((a) => a.value ?? a.description).join(' ')}`);
  }
};
const send = (method, params = {}) => new Promise((resolve) => {
  const myId = ++id;
  pending.set(myId, resolve);
  ws.send(JSON.stringify({ id: myId, method, params }));
});
const evaluate = async (expression) => {
  const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails));
  return r.result.result.value;
};
const waitFor = async (expression, what, tries = 60) => {
  for (let i = 0; i < tries; i++) {
    if (await evaluate(expression)) return;
    await sleep(150);
  }
  throw new Error(`timed out waiting for ${what}`);
};
const shot = async (name) => {
  const r = await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true });
  writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.result.data, 'base64'));
};
const clickButton = (label) => evaluate(`(() => {
  const b = [...document.querySelectorAll('button')].find((x) => x.innerText.trim() === ${JSON.stringify(label)});
  if (!b) return false;
  b.click();
  return true;
})()`);
// React tracks a textarea's value itself. Setting `.value` directly is invisible to it, so
// we call the native setter from the prototype and then fire a real `input` event.
const typeIntoTextarea = (text) => evaluate(`(() => {
  const t = document.querySelector('textarea');
  const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
  set.call(t, ${JSON.stringify(text)});
  t.dispatchEvent(new Event('input', { bubbles: true }));
})()`);
const state = async () => JSON.parse(await evaluate(`JSON.stringify({
  tally: [...document.querySelectorAll('.tally .pill')].map((p) => p.innerText),
  badges: [...document.querySelectorAll('.claim .badge:not(.wording)')].map((b) => b.innerText),
  mismatches: document.querySelectorAll('.wording-mismatch').length,
  misworded: document.querySelectorAll('.claim.misworded').length,
})`));

await send('Runtime.enable');
await send('Page.enable');
await send('Network.enable');
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine');
console.log('engine:', await evaluate(`document.querySelector('.engine').innerText`));

// 1. The wording-lie sample: right checks, wrong sentences.
await clickButton('Right checks, wrong sentences');
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'claims');
const lie = await state();
console.log('wording-lie:', JSON.stringify(lie));
await shot('wording-lie');

// 2. Swap in honest sentences: mismatches clear, verdicts do not change.
const honest = await evaluate(`fetch('samples/shop-outage.honest.json').then((r) => r.text())`);
await typeIntoTextarea(honest);
await waitFor(`document.querySelectorAll('.wording-mismatch').length === 0`, 'mismatches to clear');
const fixed = await state();
console.log('honest sentences:', JSON.stringify(fixed));

// 3. Break exactly one sentence by hand.
await typeIntoTextarea(honest.replace(/rose from [0-9.]+% to [0-9.]+%/, 'rose from 1.0% to 90.0%'));
await waitFor(`document.querySelectorAll('.wording-mismatch').length === 1`, 'one mismatch');
const one = await state();
console.log('one broken sentence:', JSON.stringify(one));
await shot('one-broken');

// 4. A tampered postmortem: false checks are contradicted, sentences still agree with them.
await evaluate(`document.querySelector('.verdict button.link')?.click()`);
await waitFor(`[...document.querySelectorAll('button')].some((b) => b.innerText.includes('false claims'))`, 'sample list');
await clickButton('Postmortem with false claims');
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'claims');
const tampered = await state();
console.log('tampered:', JSON.stringify(tampered));

// 5. The complex sample: two culprits, grouped suspects, revert evidence, steps.
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (again)');
await evaluate(`(() => {
  const all = [...document.querySelectorAll('button')].filter((x) => x.innerText.trim() === 'Postmortem with true claims');
  all[all.length - 1].click();
})()`);
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'complex claims');
const complex = JSON.parse(await evaluate(`JSON.stringify({
  groups: document.querySelectorAll('.site-group').length,
  reverts: [...document.querySelectorAll('.revert')].map((r) => r.innerText),
  tally: [...document.querySelectorAll('.tally .pill')].map((p) => p.innerText),
  mismatches: document.querySelectorAll('.wording-mismatch').length,
  headline: document.querySelector('.verdict')?.innerText ?? '',
})`));
console.log('complex:', JSON.stringify(complex));
// R8: the structured assertion under each sentence, and trace links from the template.
const r8 = JSON.parse(await evaluate(`JSON.stringify({
  claims: document.querySelectorAll('.claim').length,
  assertions: document.querySelectorAll('.claim .assertion').length,
  firstType: document.querySelector('.claim .assertion-type')?.innerText ?? '',
  template: document.querySelector('.trace-template input')?.value ?? '',
  links: [...document.querySelectorAll('.traces a')].map((a) => a.href),
})`));
console.log('r8:', JSON.stringify(r8));
await shot('complex');

// 6. Markdown export (spec 11): the button exists and is labelled, the download link holds the
// engine's text as a Blob (no network), and a click on the button reports its outcome
// (headless Chrome may refuse the clipboard; then the fallback message must show).
const md = JSON.parse(await evaluate(`(async () => {
  const button = [...document.querySelectorAll('button')].find((b) => b.innerText.trim() === 'Copy as Markdown');
  const link = [...document.querySelectorAll('a')].find((a) => a.innerText.trim() === 'Download .md');
  const text = link ? await (await fetch(link.href)).text() : '';
  button?.click();
  await new Promise((r) => setTimeout(r, 300));
  return JSON.stringify({
    button: !!button,
    label: button?.getAttribute('aria-label') ?? '',
    href: link?.href.slice(0, 5) ?? '',
    download: link?.getAttribute('download') ?? '',
    starts: text.slice(0, 26),
    tally: text.includes('- Tally: 6 supported, 0 contradicted, 0 unverifiable, 0 wording mismatches.'),
    status: document.querySelector('.export-status')?.innerText ?? '',
  });
})()`));
console.log('markdown export:', JSON.stringify(md));

// 7. The same click with clipboard permission granted: the text on the clipboard is the
// downloaded text, byte for byte.
await send('Browser.grantPermissions', {
  origin: new URL(BASE_URL).origin,
  permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'],
});
await send('Page.bringToFront');
const copied = JSON.parse(await evaluate(`(async () => {
  const button = [...document.querySelectorAll('button')].find((b) => b.innerText.trim() === 'Copy as Markdown');
  const link = [...document.querySelectorAll('a')].find((a) => a.innerText.trim() === 'Download .md');
  button.click();
  await new Promise((r) => setTimeout(r, 300));
  let clip = '';
  try { clip = await navigator.clipboard.readText(); } catch (e) { clip = 'read failed: ' + e; }
  const file = await (await fetch(link.href)).text();
  return JSON.stringify({ status: document.querySelector('.export-status')?.innerText ?? '', same: clip === file, length: clip.length });
})()`));
console.log('markdown copy (granted):', JSON.stringify(copied));
console.log('console problems:', problems.length ? problems : 'none');
// 7. The real recording (first sample): opens, and the payment fault is shown.
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (real sample)');
await evaluate(`[...document.querySelectorAll('button')].find((b) => b.innerText.trim() === 'Open bundle only').click()`);
await waitFor(`document.body.innerText.includes('CAUSE OF FAILURE')`, 'real sample verdict');
const real = JSON.parse(await evaluate(`JSON.stringify({
  file: document.body.innerText.includes('real-payment-failure.autopsy'),
  payment: [...document.querySelectorAll('.site-group')].some((g) => g.innerText.includes('payment')),
  flag: document.body.innerText.includes('paymentFailure'),
})`));
console.log('real sample:', JSON.stringify(real));
await shot('real-sample');
// 8. Kiro's postmortems on the real recording (written through MCP).
const tallyOf = async (label) => {
  await send('Page.navigate', { url: BASE_URL });
  await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (kiro)');
  await clickButton(label);
  await waitFor(`document.querySelectorAll('.claim').length > 0`, 'kiro claims');
  return (await state()).tally;
};
const kiro = await tallyOf('Written by Kiro through MCP (10 claims)');
const memory = await tallyOf('Draft written from memory (before checking)');
const corrected = await tallyOf('The same draft, corrected by Kiro');
console.log('kiro:', JSON.stringify({ kiro, memory, corrected }));
await shot('kiro-corrected');
// 9. The landing page: the hero explains the product and opens the best example in one click.
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (landing)');
await waitFor(`[...document.querySelectorAll('button')].some((b) => b.innerText.trim() === 'Open the real incident' && !b.disabled)`, 'hero buttons');
const landing = JSON.parse(await evaluate(`JSON.stringify({
  hero: document.querySelector('.hero h2')?.innerText ?? '',
  steps: document.querySelectorAll('.step').length,
  parts: document.querySelectorAll('.parts li').length,
  tags: [...document.querySelectorAll('.sample .tag')].map((t) => t.innerText),
  skip: !!document.querySelector('a.skip'),
})`));
console.log('landing:', JSON.stringify(landing));
await shot('landing');
await clickButton('Watch a wrong claim get caught');
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'hero: wrong claim');
const heroWrong = (await state()).tally;
const legend = await evaluate(`!!document.querySelector('.howto summary')`);
console.log('hero click:', JSON.stringify({ heroWrong, legend }));
// 10. A phone-sized screen: no sideways scrolling on the landing page or on a case file.
await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (mobile)');
await waitFor(`[...document.querySelectorAll('button')].some((b) => b.innerText.trim() === 'Open the real incident' && !b.disabled)`, 'hero buttons (mobile)');
// Mobile emulation widens the layout viewport to fit overflowing content, so compare with
// the real phone width (390), not with window.innerWidth.
const PHONE = 390;
const overflowing = `JSON.stringify([...document.querySelectorAll('body *')].filter((e) => e.getBoundingClientRect().right > ${PHONE} + 0.5).slice(0, 6).map((e) => e.tagName.toLowerCase() + '.' + String(e.className && e.className.baseVal !== undefined ? e.className.baseVal : e.className).split(' ')[0] + ' right=' + Math.round(e.getBoundingClientRect().right)))`;
const phoneLanding = JSON.parse(await evaluate(`JSON.stringify({ w: document.documentElement.scrollWidth, vw: ${PHONE} })`));
await shot('mobile-landing');
await clickButton('Open the real incident');
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'mobile case file');
const phoneCase = JSON.parse(await evaluate(`JSON.stringify({ w: document.documentElement.scrollWidth, vw: ${PHONE} })`));
if (phoneCase.w > PHONE) console.log('overflowing on a phone:', await evaluate(overflowing));
await shot('mobile-case');
console.log('phone:', JSON.stringify({ phoneLanding, phoneCase }));
await send('Emulation.clearDeviceMetricsOverride');

// ===== Spec 14 checks (the forensic look). Appended: none of the checks above changed. =====
const viewportShot = async (name) => {
  const r = await send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.result.data, 'base64'));
};
// 11. The landing specimen is the real recording, drawn from the file.
await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (specimen)');
await waitFor(`document.querySelectorAll('.specimen svg .node').length > 0`, 'specimen drawn');
const specimen = JSON.parse(await evaluate(`JSON.stringify({
  nodes: document.querySelectorAll('.specimen svg .node').length,
  facts: parseInt(document.querySelector('.facts dt')?.innerText ?? '0', 10),
  root: [...document.querySelectorAll('.specimen .root-tag-text')].map((t) => t.textContent),
  caption: document.querySelector('.specimen-caption')?.innerText ?? '',
  hidden: document.querySelector('.specimen')?.getAttribute('aria-hidden'),
  heartbeat: document.querySelectorAll('.specimen .beat-bad').length,
})`));
console.log('specimen:', JSON.stringify(specimen));
await sleep(800);
await viewportShot('landing-viewport');
// 12. The heartbeat in a case file: payment's bad beats and its text alternative.
await clickButton('Open the real incident');
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'case file (vitals)');
await evaluate(`[...document.querySelectorAll('.node')].find((g) => g.textContent.startsWith('payment')).dispatchEvent(new MouseEvent('click', { bubbles: true }))`);
await waitFor(`document.querySelector('.vitals')?.getAttribute('aria-label')?.startsWith('payment')`, 'payment vitals');
const vitals = JSON.parse(await evaluate(`JSON.stringify({
  bad: document.querySelectorAll('.vitals path.beat-bad').length,
  label: document.querySelector('.vitals')?.getAttribute('aria-label') ?? '',
  tag: document.querySelector('.toe-tag')?.innerText ?? '',
  onset: document.querySelector('.onset-row')?.innerText ?? '',
  stamps: document.querySelectorAll('.claim .badge:not(.wording)').length,
  exhibits: [...document.querySelectorAll('.panel-label')].map((p) => p.innerText.split(' ')[0] + ' ' + p.innerText.split(' ')[1]),
})`));
console.log('vitals:', JSON.stringify(vitals));
// 13. Reduced motion: the replay holds one frame and nothing animates.
await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (reduced motion)');
await waitFor(`document.querySelectorAll('.specimen svg .node').length > 0`, 'specimen (reduced motion)');
const head1 = await evaluate(`document.querySelector('.specimen .playhead')?.getAttribute('x1')`);
await sleep(1200);
const reduced = JSON.parse(await evaluate(`JSON.stringify({
  head2: document.querySelector('.specimen .playhead')?.getAttribute('x1'),
  edgeAnimations: [...document.querySelectorAll('.edge')].flatMap((e) => e.getAnimations()).length,
  sweep: document.querySelectorAll('.sweep').length,
  animatedDots: document.getAnimations().length,
})`));
console.log('reduced motion:', JSON.stringify({ head1, ...reduced }));
await send('Emulation.setEmulatedMedia', { features: [] });
// 14. Fonts are bundled (no request leaves the site), and the display face really loaded.
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (fonts)');
const fonts = JSON.parse(await evaluate(`(async () => {
  await document.fonts.ready;
  await document.fonts.load('700 20px "Barlow Condensed"');
  await document.fonts.load('400 14px "IBM Plex Mono"');
  return JSON.stringify({
    display: document.fonts.check('700 20px "Barlow Condensed"'),
    mono: document.fonts.check('400 14px "IBM Plex Mono"'),
  });
})()`));
const origin = new URL(BASE_URL).origin;
const foreign = [...new Set(requests.filter((u) => /^https?:/.test(u) && !u.startsWith(origin)))];
console.log('fonts:', JSON.stringify(fonts), 'foreign requests:', foreign.length ? foreign : 'none');
// 15. A 360 px phone: no sideways scrolling on the landing page or a case file.
await send('Emulation.setDeviceMetricsOverride', { width: 360, height: 780, deviceScaleFactor: 1, mobile: true });
await send('Page.navigate', { url: BASE_URL });
await waitFor(`document.body.innerText.includes('engine ready')`, 'engine (360)');
await waitFor(`document.querySelectorAll('.specimen svg .node').length > 0`, 'specimen (360)');
const narrowLanding = await evaluate(`document.documentElement.scrollWidth`);
await clickButton('Open the real incident');
await waitFor(`document.querySelectorAll('.claim').length > 0`, 'case file (360)');
const narrowCase = await evaluate(`document.documentElement.scrollWidth`);
console.log('phone 360:', JSON.stringify({ narrowLanding, narrowCase }));
await send('Emulation.clearDeviceMetricsOverride');
const expect = (cond, what) => {
  if (!cond) { console.error('FAILED:', what); process.exitCode = 1; }
};
expect(lie.mismatches === 5 && lie.tally[0] === '5 supported', 'wording-lie: 5 supported and 5 wording mismatches');
expect(fixed.mismatches === 0 && fixed.tally[0] === '5 supported', 'honest sentences clear every mismatch; verdicts unchanged');
expect(one.mismatches === 1 && one.tally[0] === '5 supported', 'one broken sentence gives exactly one mismatch');
expect(tampered.tally[1] === '3 contradicted' && tampered.mismatches === 0, 'tampered: 3 contradicted, no wording mismatches');
expect(complex.groups === 2, 'complex: suspects are grouped in two sites');
expect(complex.reverts.some((r) => r.includes('recovered')), 'complex: revert evidence is shown');
expect(complex.tally[0] === '6 supported' && complex.mismatches === 0, 'complex: honest postmortem is 6 supported');
expect(md.button && md.label.includes('Markdown'), 'markdown: a labelled "Copy as Markdown" button exists');
expect(md.href === 'blob:' && md.download === 'complex-outage.md', 'markdown: "Download .md" is a Blob link named after the bundle');
expect(md.starts === '# Autopsy incident report\n' && md.tally, 'markdown: the downloaded text is the engine report with the claims tally');
expect(/Copied|Download \.md/.test(md.status), 'markdown: the copy reports its outcome (copied, or a fallback message)');
expect(copied.status.startsWith('Copied') && copied.same, 'markdown: with permission, the clipboard holds exactly the downloaded text');
expect(r8.claims > 0 && r8.assertions === r8.claims && r8.firstType.length > 0, 'R8: every claim shows its structured assertion');
expect(r8.template.includes('{trace_id}') && r8.links.length > 0 && r8.links.every((h) => /^http:\/\/localhost:8080\/jaeger\/ui\/trace\/[0-9a-f]{32}$/.test(h)), 'R8: example traces link through the template');
expect(real.file && real.payment && real.flag, 'real sample: opens, payment is a fault site, the flag flip is shown');
expect(kiro[0] === '10 supported' && kiro[1] === '0 contradicted', 'kiro: its 10 claims are all supported');
expect(memory[1] === '3 contradicted' && memory[2] === '1 unverifiable', 'from-memory draft: 3 contradicted, 1 unverifiable');
expect(corrected[0] === '5 supported' && corrected[1] === '0 contradicted', 'corrected by kiro: 5 supported');
expect(landing.hero.includes('Is it true') && landing.steps === 3 && landing.parts === 6 && landing.skip, 'landing: hero, 3 steps, 6 parts, skip link');
expect(landing.tags[0] === 'REAL RECORDING' && landing.tags.includes('SYNTHETIC'), 'landing: samples are tagged real or synthetic');
expect(heroWrong[1] === '3 contradicted' && legend === true, 'landing: one click shows 3 contradicted claims and the legend');
expect(phoneLanding.w <= phoneLanding.vw && phoneCase.w <= phoneCase.vw, 'phone: no sideways scrolling on the landing page or a case file');
expect(specimen.nodes > 0 && specimen.nodes === specimen.facts, 'specimen: one node per service in the file, and the facts strip counts the same services');
expect(specimen.root.includes('ROOT') && specimen.caption.includes('payment') && specimen.hidden === 'true', 'specimen: a ROOT tag, a caption naming payment, the drawing hidden from screen readers');
expect(specimen.heartbeat > 0, 'specimen: the heartbeat shows red beats for the fault');
expect(vitals.bad > 0 && vitals.label.startsWith('payment') && vitals.label.includes('peak'), 'vitals: payment has red beats and a text alternative with its peak');
expect(vitals.tag === 'real-payment-failure.autopsy' && vitals.onset.startsWith('ONSET (TIME OF DEATH)'), 'case header: toe tag with the file name and the onset row');
expect(vitals.stamps === 10 && vitals.exhibits.some((e) => e.startsWith('EXHIBIT 04')), 'case view: ten verdict stamps and the exhibit labels');
expect(head1 !== null && head1 === reduced.head2 && reduced.edgeAnimations === 0 && reduced.sweep === 0, 'reduced motion: the replay holds one frame, no edge moves, no sweep');
expect(fonts.display && fonts.mono, 'fonts: Barlow Condensed and IBM Plex Mono are loaded');
expect(foreign.length === 0, 'network: no request leaves the site (fonts are bundled)');
expect(narrowLanding <= 360 && narrowCase <= 360, 'phone 360: no sideways scrolling on the landing page or a case file');
expect(problems.length === 0, 'no console errors');
ws.close();
chrome.kill();
process.exit(process.exitCode ?? 0);
