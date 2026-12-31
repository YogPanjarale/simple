// The command line: what it says, and how it ends.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(new URL('..', import.meta.url));
const ask = (...words) => new Promise(done => execFile(process.execPath, ['simple.js', ...words], { cwd: here }, (error, out, wrong) => done({ code: error?.code ?? 0, out, wrong })));
const FADE = 'projects/wokwi-fade/fade-c3.bin';

test('run says what is wrong, for people and for programs', async () => {
  const [plain, json] = await Promise.all([ask('run', 'projects/mistake', FADE, '--seconds', '1.3'), ask('run', 'projects/mistake', FADE, '--seconds', '1.3', '--json')]);
  assert.equal(plain.code, 0);
  assert.match(plain.out, /^mistake\nSimulated 1\.3 s: 1 warning\./);
  assert.match(plain.out, /Overcurrent: led1\. I = 29\.1 mA[\s\S]*What to do: Increase r1[\s\S]*Not checked/);
  const answer = JSON.parse(json.out);
  assert.deepEqual([answer.passed, answer.findings.length, answer.findings[0].severity], [true, 1, 'Warning']);
});

test('test plays the steps', async () => {
  const { code, out } = await ask('test', 'projects/remote');
  assert.equal(code, 0);
  assert.match(out, /^ {2}ok .*0 goes home[\s\S]*PASSED after/);
});

test('break tells which defects a test would miss', async () => {
  const { code, out } = await ask('break', 'projects/remote', '--kind', 'missing', '--json'), { tried, possible, results } = JSON.parse(out);
  assert.equal(tried, possible);
  const verdict = Object.fromEntries(results.map(({ defect, verdict }) => [defect, verdict]));
  // Without its chip nothing can work, and without the motor nothing turns.
  assert.equal(verdict['esp is missing'], 'caught');
  assert.equal(verdict['motor is missing'], 'caught');
  assert.ok(!Object.keys(verdict).some(defect => /supply-|\$/.test(defect)));
  assert.equal(code, results.some(({ verdict }) => verdict === 'missed' || verdict === 'error') ? 1 : 0);
});

test('A bridge across the supply of a drawing is not counted', async () => {
  const { out } = await ask('break', 'projects/remote', '--kind', 'shorts', '--json'), { results } = JSON.parse(out);
  assert.ok(results.length > 5);
  assert.ok(!results.some(({ defect }) => /3V3 and esp\.GND|supply-|esp-EN|\$/.test(defect)), JSON.stringify(results.map(({ defect }) => defect)));
  assert.ok(results.some(({ verdict }) => verdict === 'caught'));
});

test('What cannot run ends with 2 and says why', async () => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'simple-'));
  try {
    fs.writeFileSync(path.join(folder, 'a.simple'), 'parts\n  a LEDD\n');
    const answers = await Promise.all([ask(), ask('run', 'nowhere'), ask('run', folder), ask('test', 'projects/mistake', FADE), ask('run', 'projects/mistake', '--seconds', '-1'), ask('break', 'projects/remote', '--kind', 'x')]);
    assert.deepEqual(answers.map(({ code }) => code), [2, 2, 2, 2, 2, 2]);
    const said = answers.map(({ wrong }) => wrong);
    assert.match(said[1], /not there/);
    assert.match(said[2], /line 2: "LEDD" is not in the library/);
    assert.match(said[3], /no test\.json/);
    assert.match(said[4], /above 0/);
    assert.match(said[5], /missing, opens, shorts/);
  } finally { fs.rmSync(folder, { recursive: true }); }
});

test('--firmware updates the firmware first, and a file that does not fit ends with 2', async () => {
  const knob = 'projects/wokwi-knob';
  const [fitting, wrong] = await Promise.all([ask('run', knob, '--firmware', FADE, '--seconds', '0.5'), ask('run', knob, '--firmware', 'projects/s3-serial/hello-s3.bin')]);
  assert.equal(fitting.code, 0, fitting.wrong);
  assert.match(fitting.out, /^Firmware written: esp \(esp32c3\) from fade-c3\.bin \(raw binary\); reset\./);
  assert.equal(wrong.code, 2);
  assert.match(wrong.wrong, /ESP32-S3/);
});
