// The beatgrid in the page: moving it (a ms at a time, or so that a bar starts somewhere), bar markers added, moved
// and removed (tempo changes), the grid a song has after the plan, and its text in the plan.
import './setup.mjs';
import assert from 'node:assert/strict';
import { test } from 'node:test';

const { addGridMarker, applyPlan, buildBase, cleanGrid, cueMsAt, downbeatGrid, gridBeats, gridBpm, gridOf, gridShiftMs, moveGridMarker, nearestBeat, removeGridMarker, sameGrid, setGridTempo, shiftGrid } = await import('../../static/js/model.js');
const { gridChangeText, opText } = await import('../../static/js/planText.js');
const { summarizePlan } = await import('../../static/js/planSummary.js');

const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) < eps, `${a} ≈ ${b}`);

test('grids compare as the file stores them (32-bit floats)', () => {
  const a = [{ pos: 0.029, bpm: 126 }];
  assert.ok(sameGrid(a, [{ pos: Math.fround(0.029), bpm: 126 }]));
  assert.ok(!sameGrid(a, [{ pos: 0.0291, bpm: 126 }]));
  assert.ok(!sameGrid(a, [{ pos: 0.029, bpm: 126.5 }]));
  assert.ok(!sameGrid([{ pos: 0, beats: 4 }, { pos: 2, bpm: 120 }], [{ pos: 0, beats: 8 }, { pos: 2, bpm: 120 }]));
  assert.ok(sameGrid(null, undefined) && !sameGrid(a, null));
});

test('only grids Serato can use are kept', () => {
  assert.deepEqual(cleanGrid([{ pos: -0.05, bpm: 128, extra: 1 }]), [{ pos: -0.05, bpm: 128 }]);
  for (const bad of [[], null, [{ pos: 0.1 }], [{ pos: 0.1, bpm: 500 }], [{ pos: NaN, bpm: 120 }], [{ pos: 2, beats: 4 }, { pos: 1, bpm: 120 }], [{ pos: 0, beats: 0 }, { pos: 1, bpm: 120 }]]) {
    assert.equal(cleanGrid(bad), null, JSON.stringify(bad));
  }
});

test('moving a grid moves every marker; the offset is counted from the file’s grid', () => {
  const file = [{ pos: 0.5, beats: 64 }, { pos: 30.6, bpm: 127.5 }];
  const moved = shiftGrid(file, 0.012);
  close(moved[0].pos, 0.512);
  close(moved[1].pos, 30.612);
  assert.equal(moved[0].beats, 64);
  assert.equal(gridShiftMs(moved, file), 12);
  assert.equal(gridShiftMs(shiftGrid(file, -0.0031), file), -3.1);
  assert.equal(gridShiftMs([{ pos: 0.512, beats: 64 }, { pos: 30.7, bpm: 127.5 }], file), null); // moved apart: not a shift
  assert.equal(gridShiftMs([{ pos: 0.5, bpm: 127.5 }], file), null);
  assert.equal(gridBpm(file, 10), 60 * 64 / 30.1);
  assert.equal(gridBpm(file, 40), 127.5);
});

test('a bar can start at any spot: the marker goes to the bar start nearest where it was', () => {
  const grid = [{ pos: 0.046, bpm: 126 }]; // a bar every 1.905 s
  const bar = 240 / 126;
  const moved = downbeatGrid(grid, 45.77); // 45.77 s becomes the start of a bar
  close(moved[0].pos, 45.77 - 24 * bar); // 24 bars before it: next to where the marker was
  assert.ok(Math.abs(moved[0].pos - 0.046) <= bar / 2);
  const beats = gridBeats(moved, 45, 46.5).filter((b) => b.n % 4 === 0);
  close(beats[0].t, 45.77, 1e-6);
  assert.equal(beats[0].n / 4 + 1, 25); // bar 25, as before
  assert.equal(downbeatGrid([{ pos: 0, beats: 4 }, { pos: 2, bpm: 120 }], 1), null); // not with tempo changes
});

test('with snapping, the nearest beat starts the bar: every beat stays where it was', () => {
  const grid = [{ pos: 0.5, bpm: 120 }]; // beats every 0.5 s, bars from 0.5 s
  const beat = nearestBeat(10.27, grid); // 10.5 (beat 20 from the marker: the start of bar 6)
  const moved = downbeatGrid(grid, nearestBeat(11.02, grid)); // 11.0: the 2nd beat of bar 6 becomes a downbeat
  close(beat, 10.5);
  const before = gridBeats(grid, 0, 20).map((b) => b.t);
  const after = gridBeats(moved, 0, 20).map((b) => b.t);
  after.forEach((t, i) => close(t, before[i], 1e-9));
  assert.ok(gridBeats(moved, 10.9, 11.1).some((b) => Math.abs(b.t - 11) < 1e-9 && b.n % 4 === 0));
});

test('new cues snap to the grid as moved in the plan', () => {
  const file = { grid: [{ pos: 0.5, bpm: 120 }], shiftMs: 0 };
  assert.equal(cueMsAt(10.27, file, true), 10500);
  assert.equal(cueMsAt(10.27, { ...file, grid: shiftGrid(file.grid, 0.02) }, true), 10520);
});

test('the plan’s grid replaces the file’s; its text says how far it moves', () => {
  const base = buildBase({ rootId: 0, tracks: [{ id: 1, title: 'A', artist: 'B', fileName: 'a.mp3', path: '/m/a.mp3' }], crates: [], memberships: [], snapshot: {} });
  const file = [{ pos: 0.029, bpm: 126 }];
  const changes = [
    { id: 'a', at: 1, ops: [{ type: 'setGrid', asset: 1, value: shiftGrid(file, 0.004), was: file }] },
    { id: 'b', at: 2, ops: [{ type: 'setGrid', asset: 1, value: shiftGrid(file, 0.012), was: file }] },
  ];
  const eff = applyPlan(base, changes);
  assert.deepEqual(eff.issues, []);
  close(gridOf(eff, 1, file)[0].pos, 0.041);
  assert.equal(gridOf(eff, 2, file), file); // a song without a move keeps the file's
  const ctx = { eff, changes, quality: () => null };
  assert.match(opText(ctx, changes[1].ops[0]), /B – A.*12\.0 ms/);
  const groups = summarizePlan({ eff, changes, skip: new Set(), trackLabel: () => 'B – A', opText: (op) => opText(ctx, op) });
  const grids = groups.find((g) => g.kind === 'grids');
  assert.equal(grids.items.length, 1); // one item per song
  assert.match(grids.items[0].text, /12\.0 ms/);
  const earlier = applyPlan(base, [{ id: 'c', at: 1, ops: [{ type: 'setGrid', asset: 1, value: shiftGrid(file, -1.25), was: file }] }]);
  assert.equal(opText({ eff: earlier, changes: [], quality: () => null }, { type: 'setGrid', asset: 1, value: shiftGrid(file, -1.25), was: file }).includes('1.250'), true);
});

test('a bar marker is added at the nearest bar start, and no beat moves', () => {
  const grid = [{ pos: 0.5, bpm: 120 }]; // beats every 0.5 s, bars every 2 s from 0.5 s
  const { grid: two, at } = addGridMarker(grid, 33.2); // nearest bar start: 32.5 (16 bars in)
  assert.equal(at, 1);
  assert.deepEqual(two, [{ pos: 0.5, beats: 64 }, { pos: 32.5, bpm: 120 }]);
  const before = gridBeats(grid, 0, 60).map((b) => [b.t, b.n]);
  gridBeats(two, 0, 60).forEach((b, i) => {
    close(b.t, before[i][0]);
    assert.equal(b.n, before[i][1]); // bars counted as before
  });
  // inside a stretch: the beats are split between the two
  const three = addGridMarker(two, 10.4).grid; // 10.5: 20 beats after the first marker
  assert.deepEqual(three, [{ pos: 0.5, beats: 20 }, { pos: 10.5, beats: 44 }, { pos: 32.5, bpm: 120 }]);
  // before the first marker (not before 0 s), and where a marker already is
  assert.deepEqual(addGridMarker([{ pos: 8.5, bpm: 120 }], 2.6), { grid: [{ pos: 2.5, beats: 12 }, { pos: 8.5, bpm: 120 }], at: 0 });
  assert.deepEqual(addGridMarker([{ pos: 1.5, bpm: 120 }], 0.2), { grid: [{ pos: 1.5, bpm: 120 }], at: 0 });
  assert.equal(addGridMarker(two, 32.9).at, 1);
  assert.equal(addGridMarker(two, 32.9).grid, two);
  assert.equal(addGridMarker(null, 3), null);
});

test('moving a bar marker changes the tempo on both sides of it; the last keeps its tempo', () => {
  const grid = [{ pos: 0.5, beats: 64 }, { pos: 32.5, beats: 32 }, { pos: 48.5, bpm: 120 }];
  const moved = moveGridMarker(grid, 1, 32.6);
  assert.deepEqual(moved.map((m) => m.pos), [0.5, 32.6, 48.5]);
  close(gridBpm(moved, 10), (60 * 64) / 32.1);
  close(gridBpm(moved, 40), (60 * 32) / 15.9);
  assert.equal(gridBpm(moveGridMarker(grid, 2, 48.7), 50), 120);
  assert.equal(moveGridMarker(grid, 1, 48.6), null); // past the next marker
  assert.equal(moveGridMarker(grid, 1, 0.6), null); // 64 beats in 0.1 s: far too fast
  assert.deepEqual(moveGridMarker([{ pos: 0.5, bpm: 120 }], 0, 0.52), [{ pos: 0.52, bpm: 120 }]); // one marker: the whole grid
});

test('removing a bar marker: its neighbours stay and the stretch before it goes on', () => {
  const grid = [{ pos: 0.5, beats: 64 }, { pos: 32.6, beats: 32 }, { pos: 48.5, bpm: 120 }];
  assert.deepEqual(removeGridMarker(grid, 1), [{ pos: 0.5, beats: 96 }, { pos: 48.5, bpm: 120 }]);
  const last = removeGridMarker(grid, 2);
  assert.equal(last.length, 2);
  close(last[1].bpm, (60 * 32) / 15.9);
  assert.deepEqual(removeGridMarker(grid, 0), [{ pos: 32.6, beats: 32 }, { pos: 48.5, bpm: 120 }]);
  assert.equal(removeGridMarker([{ pos: 0.5, bpm: 120 }], 0), null);
});

test('the plan keeps grids with bar markers added; the text says what changed', () => {
  const base = buildBase({ rootId: 0, tracks: [{ id: 1, title: 'A', artist: 'B', fileName: 'a.mp3', path: '/m/a.mp3' }], crates: [], memberships: [], snapshot: {} });
  const file = [{ pos: 0.5, bpm: 120 }];
  const two = [{ pos: 0.5, beats: 64 }, { pos: 32.5, bpm: 120 }];
  const eff = applyPlan(base, [{ id: 'a', at: 1, ops: [{ type: 'setGrid', asset: 1, value: two, was: file }] }]);
  assert.deepEqual(eff.issues, []);
  assert.deepEqual(gridOf(eff, 1, file), two);
  assert.match(gridChangeText(two, file), /1 → 2/);
  assert.match(gridChangeText(removeGridMarker(two, 1), two), /2 → 1/);
  assert.match(gridChangeText(moveGridMarker(two, 1, 32.6), two), /1 marker moved/);
  assert.match(gridChangeText(shiftGrid(two, 0.003), two), /3\.0 ms later/);
  const bad = applyPlan(base, [{ id: 'a', at: 1, ops: [{ type: 'setGrid', asset: 1, value: [{ pos: 0.5, beats: 0 }, { pos: 32.5, bpm: 120 }], was: file }] }]);
  assert.equal(bad.issues.length, 1);
});

test('a typed tempo: after the last marker it is the tempo, between markers the next marker moves', () => {
  const one = [{ pos: 0.046, bpm: 125.92 }];
  assert.deepEqual(setGridTempo(one, 90, 126), [{ pos: 0.046, bpm: 126 }]); // the marker stays where it is
  assert.equal(setGridTempo(one, 0, 19), null);
  assert.equal(setGridTempo(one, 0, 401), null);
  assert.equal(setGridTempo(one, 0, NaN), null);

  const two = [{ pos: 0, beats: 64 }, { pos: 32, beats: 64 }, { pos: 62, bpm: 128 }];
  // the first stretch (120 BPM) at 124: marker 2 comes earlier, marker 3 stays, so the second stretch slows down
  const got = setGridTempo(two, 10, 124);
  close(got[1].pos, (60 * 64) / 124);
  assert.equal(got[2].pos, 62);
  close(gridBpm(got, 10), 124);
  assert.ok(gridBpm(got, 40) < gridBpm(two, 40));
  assert.deepEqual(setGridTempo(two, 70, 127)[2], { pos: 62, bpm: 127 });
  assert.equal(setGridTempo(two, 10, 30), null); // marker 2 would pass marker 3
  assert.equal(gridChangeText(setGridTempo(one, 0, 126), one), 'tempo 125.92 → 126.00 BPM');
  assert.equal(gridChangeText(got, two), '1 marker moved');
});
