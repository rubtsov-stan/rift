#!/usr/bin/env node
// Checks the rift-diff/v1 schemas and every example stream under
// docs/schema/examples/: each record against its schema, then the rules a
// schema cannot state (record order, edit runs covering their ranges, footer
// totals matching the records). Then breaks each rule in a copy of an
// example and requires the check to catch it. No dependencies.
// Run: node scripts/check-output-schema.js [STREAM...]. With paths it checks
// those streams instead. Exits non-zero on the first failure.
'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const { load, checkKeywords, validator } = require('./json-schema-subset.js');

const DIR = path.join(__dirname, '..', 'docs', 'schema');
const schemas = load(DIR);
const { validate } = validator(schemas);
const TYPES = ['header', 'move', 'hunk', 'key', 'file', 'error', 'footer'];
const BODY = { lines: ['hunk'], key: ['key'], dirs: ['file', 'hunk'] };
const FOOTER = { lines: ['a', 'b', 'equal', 'differs', 'approx', 'moves'], key: ['keys'], dirs: ['files'] };

for (const [f, s] of schemas) checkKeywords(s, f);
for (const t of TYPES) assert(schemas.has(`${t}.json`), `schema of ${t}`);
// The shared shapes are copies of the serve protocol's; keep them equal.
const protocol = JSON.parse(fs.readFileSync(path.join(DIR, '..', 'protocol', 'defs.json'), 'utf8'));
for (const d of ['count', 'line', 'range']) {
  assert.deepStrictEqual(schemas.get('defs.json').$defs[d], protocol.$defs[d], `defs.json ${d} differs from docs/protocol/defs.json`);
}

const sum = (xs) => xs.reduce((a, b) => a + b, 0);

// Errors of one stream, a list of records, as "record N: message".
function check(records) {
  const errs = [];
  const err = (i, m) => errs.push(`record ${i + 1}: ${m}`);
  if (records.length === 0) return ['the stream is empty'];
  records.forEach((r, i) => {
    if (typeof r !== 'object' || r === null || Array.isArray(r)) return err(i, 'not an object');
    if (!TYPES.includes(r.t)) return err(i, `unknown type ${JSON.stringify(r.t)}`);
    for (const e of validate(schemas.get(`${r.t}.json`), r, `${r.t}.json`)) err(i, e);
  });
  if (errs.length) return errs;

  const head = records[0], foot = records[records.length - 1];
  if (head.t !== 'header') return [`record 1: the first record is ${head.t}, not header`];
  if (foot.t !== 'footer') return [`record ${records.length}: the last record is ${foot.t}, not footer: the stream was cut off`];
  const mode = head.mode;
  if ((mode === 'key') !== ('key' in head)) err(0, 'key is set exactly in key mode');
  for (const s of 'ab') if ((mode === 'dirs') !== !('bytes' in head[s])) err(0, `${s} is a directory exactly in dirs mode`);

  // Order: header, moves, then the mode's body records, then an optional
  // error, then the footer.
  let phase = 'moves';
  const body = records.slice(1, -1);
  body.forEach((r, j) => {
    const i = j + 1;
    if (r.t === 'header' || r.t === 'footer') return err(i, `a second ${r.t}`);
    if (phase === 'error') return err(i, `${r.t} after an error`);
    if (r.t === 'error') { phase = 'error'; return; }
    if (r.t === 'move') { if (phase !== 'moves') err(i, 'move after the body began'); return; }
    phase = 'body';
    if (!BODY[mode].includes(r.t)) err(i, `${r.t} in ${mode} mode`);
    if (head.summary && r.t === 'hunk') err(i, 'hunk in a --summary stream');
    if (r.t === 'hunk' && (mode === 'dirs') !== ('file' in r)) err(i, 'a hunk names its file exactly in dirs mode');
    if (r.t === 'file' && (r.status === 'type') !== ('a' in r && 'b' in r)) err(i, 'a and b are given exactly for status type');
    if (r.t === 'file' && ('a' in r) !== ('b' in r)) err(i, 'a without b');
  });

  // Each body record with its index in the stream, by type.
  const of = (t) => body.map((r, j) => [r, j + 1]).filter(([r]) => r.t === t);
  const hunks = of('hunk'), files = of('file'), keys = of('key'), moves = of('move');
  const failed = body.some((r) => r.t === 'error');

  // Hunks: edit runs cover both ranges; approx exactly when a reason is given;
  // ascending segments (per file in directory mode).
  const lastSeg = new Map();
  hunks.forEach(([h, i]) => {
    // Lines (at 1) or bytes (at 2) of the runs with the given ops.
    const runs = (ops, at = 1) => sum(h.edits.filter((e) => ops.includes(e[0])).map((e) => e[at]));
    if (runs('=-') !== h.a.count) err(i, `= and - runs make ${runs('=-')} lines, a.count is ${h.a.count}`);
    if (runs('=+') !== h.b.count) err(i, `= and + runs make ${runs('=+')} lines, b.count is ${h.b.count}`);
    if ((h.status === 'approx') !== ('reason' in h)) err(i, 'reason is given exactly for status approx');
    if (h.status === 'approx' && h.edits.map((e) => e[0]).join('') !== '-+') err(i, 'an approx hunk is one - run and one + run');
    if (h.edits.some((e, j) => j > 0 && e[0] === h.edits[j - 1][0])) err(i, 'two runs in a row with the same op');
    const offsets = h.edits.map((e) => e.length === 3);
    if (offsets.some((o) => o !== offsets[0])) err(i, 'some runs have bytes and some do not');
    if (offsets[0] !== ('a_bytes' in h) || offsets[0] !== ('b_bytes' in h)) err(i, 'byte ranges come with bytes on every run');
    if (offsets[0] && 'a_bytes' in h && 'b_bytes' in h) {
      if (runs('=-', 2) !== h.a_bytes.count) err(i, `= and - runs make ${runs('=-', 2)} bytes, a_bytes.count is ${h.a_bytes.count}`);
      if (runs('=+', 2) !== h.b_bytes.count) err(i, `= and + runs make ${runs('=+', 2)} bytes, b_bytes.count is ${h.b_bytes.count}`);
    }
    if (h.lines) {
      for (const op of '-+') {
        const n = h.lines.filter((l) => l.op === op).length;
        if (n !== runs(op)) err(i, `${n} text lines with op ${op}, the runs say ${runs(op)}`);
      }
    }
    const scope = h.file || '';
    if (mode === 'dirs') {
      const f = records.slice(0, i).reverse().find((r) => r.t === 'file');
      if (!f || f.path !== h.file || f.status !== 'changed') err(i, `hunk of ${h.file} does not follow its changed file record`);
    }
    const prev = lastSeg.get(scope);
    if (prev && h.seg <= prev.seg) err(i, 'segments not in ascending order');
    if (prev && (h.a.start < prev.a.start + prev.a.count || h.b.start < prev.b.start + prev.b.count)) err(i, 'hunks not in file order or overlapping');
    if (mode === 'lines' && foot.a && foot.b && (h.a.start + h.a.count - 1 > foot.a.lines || h.b.start + h.b.count - 1 > foot.b.lines)) err(i, 'a hunk past the end of a file');
    lastSeg.set(scope, h);
  });

  keys.forEach(([k, i]) => {
    const want = { '+': [false, true], '-': [true, false], '~': [true, true] }[k.op];
    if ((k.a_line !== null) !== want[0] || (k.b_line !== null) !== want[1]) err(i, `key ${k.op} with lines ${k.a_line}/${k.b_line}`);
  });

  moves.forEach(([m, i], j) => {
    if (m.a.count !== m.b.count) err(i, `a move of ${m.a.count} lines in A and ${m.b.count} in B`);
    const prev = j > 0 && moves[j - 1][0];
    if (prev && m.a.start < prev.a.start + prev.a.count) err(i, 'moves not in A order or overlapping');
  });

  // Footer: the mode's groups only; exit and totals agree with the records.
  const fi = records.length - 1;
  for (const g of Object.values(FOOTER).flat()) {
    if (g in foot && !FOOTER[mode].includes(g)) err(fi, `${g} in a ${mode} footer`);
  }
  if (failed && foot.exit !== 2) err(fi, 'exit is 2 after an error');
  if (failed) return errs;
  if (foot.exit === 2) err(fi, 'exit 2 without an error record');
  for (const g of FOOTER[mode]) if (!(g in foot)) err(fi, `missing ${g}`);
  if (errs.length) return errs;
  // A key or dirs footer: exit 1 exactly with records, and a count per value.
  const tally = (recs, field, group, names) => {
    if ((foot.exit === 1) !== (recs.length > 0)) err(fi, `exit ${foot.exit} with ${recs.length} ${recs.length ? recs[0][0].t : ''} records`);
    for (const [value, name] of names) {
      const n = recs.filter(([r]) => r[field] === value).length;
      if (n !== foot[group][name]) err(fi, `${n} ${name} ${group}, the footer says ${foot[group][name]}`);
    }
  };
  if (mode === 'lines') {
    const diff = foot.differs.segments + foot.approx.segments > 0;
    if ((foot.exit === 1) !== diff) err(fi, `exit ${foot.exit} with ${foot.differs.segments + foot.approx.segments} differing segments`);
    for (const s of 'ab') {
      const parts = foot.equal[`${s}_lines`] + foot.differs[`${s}_lines`] + foot.approx[`${s}_lines`];
      if (parts !== foot[s].lines) err(fi, `${s}: equal, differs and approx lines make ${parts}, not ${foot[s].lines}`);
    }
    if (foot.equal.a_lines !== foot.equal.b_lines) err(fi, 'equal lines differ between a and b');
    if (sum(Object.values(foot.approx.by_reason)) !== foot.approx.segments) err(fi, 'approx by_reason does not add up to approx segments');
    if (!head.summary) {
      for (const st of ['differs', 'approx']) {
        const hs = hunks.map(([h]) => h).filter((h) => h.status === st);
        if (hs.length !== foot[st].segments) err(fi, `${hs.length} ${st} hunks, the footer says ${foot[st].segments}`);
        for (const s of 'ab') {
          const n = sum(hs.map((h) => h[s].count));
          if (n !== foot[st][`${s}_lines`]) err(fi, `${st} hunks hold ${n} lines of ${s}, the footer says ${foot[st][`${s}_lines`]}`);
        }
      }
    }
    if (moves.length !== foot.moves.blocks) err(fi, `${moves.length} moves, the footer says ${foot.moves.blocks}`);
    if (sum(moves.map(([m]) => m.a.count)) !== foot.moves.lines) err(fi, 'moved lines do not add up');
    if (foot.moves.state === 'off' && moves.length) err(fi, 'moves with the search off');
  } else if (mode === 'key') {
    tally(keys, 'op', 'keys', [['+', 'added'], ['-', 'removed'], ['~', 'changed']]);
  } else {
    tally(files, 'status', 'files', ['changed', 'only_a', 'only_b', 'type', 'symlink'].map((s) => [s, s]));
  }
  return errs;
}

const read = (f) => fs.readFileSync(f, 'utf8').split('\n').filter((l) => l !== '').map((l) => JSON.parse(l));

// With paths, check those streams (the output of rift --format ndjson)
// instead of the examples.
const streams = process.argv.slice(2);
if (streams.length > 0) {
  for (const f of streams) {
    const text = fs.readFileSync(f, 'utf8');
    assert(text === '' || text.endsWith('\n'), `${f}: the last record has no newline`);
    const errs = check(read(f));
    assert.deepStrictEqual(errs, [], `${f}:\n${errs.join('\n')}`);
  }
  console.log(`rift-diff/v1: ${streams.length} streams checked`);
  process.exit(0);
}

const examples = new Map();
const EX = path.join(DIR, 'examples');
for (const f of fs.readdirSync(EX).filter((f) => f.endsWith('.ndjson'))) examples.set(f, read(path.join(EX, f)));
assert(examples.size >= 7, 'the examples cover each mode');
for (const [f, recs] of examples) {
  const errs = check(recs);
  assert.deepStrictEqual(errs, [], `${f}:\n${errs.join('\n')}`);
}

// A check that accepts anything checks nothing: each broken copy must fail.
let caught = 0;
const broken = (f, why, change) => {
  caught += 1;
  const recs = JSON.parse(JSON.stringify(examples.get(f)));
  change(recs);
  assert.notDeepStrictEqual(check(recs), [], `${f}: ${why} was not caught`);
};
const at = (recs, t, n = 0) => recs.filter((r) => r.t === t)[n];
broken('lines.ndjson', 'a cut-off stream', (r) => r.pop());
broken('lines.ndjson', 'an unknown field', (r) => { at(r, 'hunk').extra = 1; });
broken('lines.ndjson', 'a run that misses a line', (r) => { at(r, 'hunk').edits[1][1] = 1; });
broken('lines.ndjson', 'approx without a reason', (r) => { delete at(r, 'hunk', 1).reason; });
broken('lines.ndjson', 'a reason on a differs hunk', (r) => { at(r, 'hunk').reason = 'budget'; });
broken('lines.ndjson', 'segments out of order', (r) => { at(r, 'hunk', 1).seg = 0; });
broken('lines.ndjson', 'a move after a hunk', (r) => { r.splice(3, 0, r.splice(1, 1)[0]); });
broken('lines.ndjson', 'footer totals that do not match', (r) => { at(r, 'footer').differs.a_lines = 4; });
broken('lines.ndjson', 'exit 0 with differences', (r) => { at(r, 'footer').exit = 0; });
broken('lines.ndjson', '0-based lines', (r) => { at(r, 'move').a.start = 0; });
broken('lines.ndjson', 'a hunk in key mode', (r) => { r[0].mode = 'key'; r[0].key = 'csv:id'; });
broken('text-offsets.ndjson', 'bytes that do not add up', (r) => { at(r, 'hunk').edits[0][2] = 8; });
broken('text-offsets.ndjson', 'a text line too few', (r) => { at(r, 'hunk').lines.pop(); });
broken('text-offsets.ndjson', 'an unknown eol', (r) => { at(r, 'hunk').lines[2].eol = 'cr'; });
broken('summary.ndjson', 'a hunk in a --summary stream', (r) => {
  r.splice(2, 0, { t: 'hunk', seg: 1, status: 'differs', a: { start: 1, count: 1 }, b: { start: 1, count: 1 }, edits: [['-', 1], ['+', 1]] });
});
broken('key.ndjson', 'an added key with an A line', (r) => { at(r, 'key', 2).a_line = 3; });
broken('key.ndjson', 'key totals that do not match', (r) => { at(r, 'footer').keys.added = 2; });
broken('dirs.ndjson', 'a hunk of an unnamed file', (r) => { at(r, 'hunk').file = 'other.txt'; });
broken('dirs.ndjson', 'file totals that do not match', (r) => { at(r, 'footer').files.only_b = 0; });
broken('error.ndjson', 'exit 1 after an error', (r) => { at(r, 'footer').exit = 1; });
broken('identical.ndjson', 'mtime_nsec out of range', (r) => { r[0].a.mtime_nsec = 1e12; });
broken('text-offsets.ndjson', 'an uppercase hash', (r) => { r[0].a.xxh3_128 = r[0].a.xxh3_128.toUpperCase(); });
broken('text-offsets.ndjson', 'a hash one digit long', (r) => { r[0].a.xxh3_128 += '0'; });
broken('lines.ndjson', 'a move of unequal ranges', (r) => { at(r, 'move').b.count = 5; });
broken('lines.ndjson', 'a files group in a lines footer', (r) => { at(r, 'footer').files = at(examples.get('dirs.ndjson').slice(), 'footer').files; });
broken('lines.ndjson', 'a file on a lines hunk', (r) => { at(r, 'hunk').file = 'x'; });
broken('dirs.ndjson', 'a hunk before its file record', (r) => { r.splice(3, 2, r[4], r[3]); });
broken('dirs.ndjson', 'status type without kinds', (r) => { delete at(r, 'file', 1).a; delete at(r, 'file', 1).b; });
broken('identical.ndjson', 'an empty stream', (r) => { r.length = 0; });
broken('identical.ndjson', 'a null record', (r) => { r.splice(1, 0, null); });
broken('lines.ndjson', 'a field named constructor', (r) => { at(r, 'hunk').constructor = 5; });
broken('lines.ndjson', 'an empty run', (r) => { at(r, 'hunk').edits.push(['+', 0]); });
broken('lines.ndjson', 'two runs with one op', (r) => { const h = at(r, 'hunk'); h.edits = [['=', 1], ['-', 1], ['-', 1], ['+', 3]]; });
broken('lines.ndjson', 'hunks out of file order', (r) => { at(r, 'hunk', 1).a.start = 11; });
broken('lines.ndjson', 'a hunk past the end', (r) => { const h = at(r, 'hunk', 1); h.a.start = 98; h.b.start = 99; });
broken('lines.ndjson', 'moves with the search off', (r) => { at(r, 'footer').moves.state = 'off'; });
broken('dirs.ndjson', 'a directory with a size', (r) => { r[0].a.bytes = 0; r[0].a.mtime_s = 1; r[0].a.mtime_nsec = 0; });
broken('lines.ndjson', 'a file without a size', (r) => { r[0].a = { path: 'a.sql' }; });

console.log(`rift-diff/v1: ${schemas.size} schemas, ${examples.size} example streams, ${caught} broken copies caught`);
