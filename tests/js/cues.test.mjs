// Hot cues in the page: snapping to Serato's beatgrid, the cues a song has after the plan, and their text.
import './setup.mjs';
import assert from 'node:assert/strict';
import { test } from 'node:test';

const { applyPlan, buildBase, carryCues, changesAfterApply, cleanCue, cueOffsetMs, cuesOf, cueTime, nearestBeat } = await import('../../static/js/model.js');
const { opText } = await import('../../static/js/planText.js');
const { summarizePlan } = await import('../../static/js/planSummary.js');

const close = (a, b) => assert.ok(Math.abs(a - b) < 1e-9, `${a} ≈ ${b}`);

test('after an apply, cue and grid edits of songs whose file was not written stay in the plan', () => {
  const changes = [
    { id: 'a', ops: [{ type: 'setTag', asset: 1, field: 'genre', value: 'House', was: '' }, { type: 'setCue', asset: 1, slot: 0, value: null, was: null }] },
    { id: 'b', ops: [{ type: 'setCue', asset: 2, slot: 1, value: null, was: null }] },
    { id: 'c', ops: [{ type: 'setGrid', asset: 1, value: [], was: [] }, { type: 'later', asset: 2 }] },
  ];
  const kept = changesAfterApply(changes, [{ asset: 1, reason: '…' }]);
  assert.deepEqual(
    kept.map((ch) => [ch.id, ch.ops.map((o) => o.type)]),
    [
      ['a', ['setCue']],
      ['c', ['setGrid', 'later']],
    ],
  );
  assert.deepEqual(changesAfterApply(changes).map((ch) => ch.id), ['c']); // all written: only what Apply does not do
});

test('a cue keeps any color it has, and its name is cleaned', () => {
  assert.deepEqual(cleanCue({ ms: 5, color: 0x000000, name: ' Drop ' }), { ms: 5, color: 0, name: 'Drop' });
  assert.deepEqual(cleanCue({ ms: 5, color: 0xc02626, name: '' }), { ms: 5, color: 0xc02626, name: '' });
  assert.equal(cleanCue({ ms: 5, color: 0x1000000, name: '' }), null);
  assert.equal(cleanCue({ ms: -1, color: 0xcc0000, name: '' }), null);
});

test('a cue snaps to the nearest beat of a one-marker grid, before and after the marker', () => {
  const grid = [{ pos: 0.5, bpm: 120 }]; // a beat every 0.5 s from 0.5 s, and on back to 0
  close(nearestBeat(10.2, grid), 10.0);
  close(nearestBeat(10.3, grid), 10.5);
  close(nearestBeat(0.1, grid), 0.0);
  assert.equal(nearestBeat(3, null), null);
});

test('a grid with several markers keeps each stretch to its own beat length', () => {
  const grid = [
    { pos: 1, beats: 4 }, // 1 → 3: four beats of 0.5 s
    { pos: 3, bpm: 60 }, // then a beat a second
  ];
  close(nearestBeat(2.2, grid), 2.0);
  close(nearestBeat(2.8, grid), 3.0);
  close(nearestBeat(4.4, grid), 4.0);
  close(nearestBeat(0.3, grid), 0.5); // before the first marker the first stretch goes on
});

test('the plan’s cues lay over the file’s, slot by slot', () => {
  const base = buildBase({ rootId: 0, tracks: [{ id: 1, title: 'A', artist: 'B', fileName: 'a.mp3', path: '/m/a.mp3' }], crates: [], memberships: [], snapshot: {} });
  const file = [
    { slot: 0, ms: 1000, color: 0xcc0000, name: '' },
    { slot: 2, ms: 5000, color: 0x0000cc, name: 'Out' },
  ];
  const changes = [
    { id: 'a', at: 1, ops: [{ type: 'setCue', asset: 1, slot: 0, value: null, was: { ms: 1000, color: 0xcc0000, name: '' } }] },
    { id: 'b', at: 2, ops: [{ type: 'setCue', asset: 1, slot: 4, value: { ms: 61234, color: 0x00cc00, name: 'Drop' }, was: null }] },
  ];
  const eff = applyPlan(base, changes);
  assert.deepEqual([...cuesOf(eff, 1, file)], [
    [2, { ms: 5000, color: 0x0000cc, name: 'Out' }],
    [4, { ms: 61234, color: 0x00cc00, name: 'Drop' }],
  ]);
  assert.equal(cueTime(61234), '1:01.2');
  const ctx = { eff, changes, quality: () => null };
  assert.match(opText(ctx, changes[1].ops[0]), /B – A/);
  assert.match(opText(ctx, changes[1].ops[0]), /1:01\.2/);
  const groups = summarizePlan({ eff, changes, skip: new Set(), trackLabel: () => 'B – A', opText: (op) => opText(ctx, op) });
  const cues = groups.find((g) => g.kind === 'cues');
  assert.equal(cues.items.length, 1); // one item per song
  assert.match(cues.items[0].text, /1 → .*5 → 1:01\.2/);
});

test('merging duplicates: the copies are lined up by their shifts and, with the same tempo, their beatgrids', () => {
  // an MP3 Serato plays 38 ms late and an M4A of the same audio: the same spot is 38 ms earlier in the M4A
  assert.equal(cueOffsetMs({ shiftMs: 38 }, { shiftMs: 0 }), -38);
  // same tempo: the beats line up (5 ms of encoder delay)
  const beat = 60 / 128;
  close(cueOffsetMs({ shiftMs: 0, grid: [{ pos: 0.1, bpm: 128 }] }, { shiftMs: 0, grid: [{ pos: 0.105 + 8 * beat, bpm: 128 }] }), 5);
  // far apart (more than 50 ms off the beat) or other tempos: the shifts alone
  assert.equal(cueOffsetMs({ shiftMs: 0, grid: [{ pos: 0.1, bpm: 128 }] }, { shiftMs: 0, grid: [{ pos: 0.3, bpm: 128 }] }), 0);
  assert.equal(cueOffsetMs({ shiftMs: 0, grid: [{ pos: 0.1, bpm: 128 }] }, { shiftMs: 0, grid: [{ pos: 0.105, bpm: 126 }] }), 0);
});

test('merging duplicates: cues go into their own slot or the first free one, never twice', () => {
  const keeper = { cues: new Map([[0, { ms: 1000, color: 0xcc0000, name: '' }], [1, { ms: 5000, color: 0xcc8800, name: '' }]]), shiftMs: 0, grid: null };
  const from = {
    shiftMs: 0,
    grid: null,
    cues: [
      { slot: 0, ms: 1010, color: 0xcc0000, name: '' }, // the keeper has it already (10 ms off)
      { slot: 1, ms: 9000, color: 0x00cc00, name: 'Drop' }, // slot taken: the first free one
      { slot: 4, ms: 20000, color: 0x0000cc, name: '' }, // its own slot
    ],
  };
  const got = carryCues([from], keeper);
  assert.deepEqual(got.moves, [
    { slot: 2, value: { ms: 9000, color: 0x00cc00, name: 'Drop' } },
    { slot: 4, value: { ms: 20000, color: 0x0000cc, name: '' } },
  ]);
  assert.equal(got.had, 1);
  assert.equal(got.full, 0);
  // a second copy with the same cues adds nothing
  assert.deepEqual(carryCues([from, from], keeper).moves.length, 2);
  // a full keeper
  const full = { cues: new Map([...Array(8).keys()].map((s) => [s, { ms: 100000 + s * 1000, color: 0, name: '' }])), shiftMs: 0, grid: null };
  assert.deepEqual(carryCues([from], full), { moves: [], had: 0, full: 3 });
  // shifted into the keeper's time
  assert.equal(carryCues([{ ...from, shiftMs: 38 }], { cues: new Map(), shiftMs: 0 }).moves[0].value.ms, 1010 - 38);
});
