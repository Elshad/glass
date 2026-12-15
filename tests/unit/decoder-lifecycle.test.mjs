// The decoder's lifecycle in VideoStream (web/video-stream.js), with a stand-in for WebCodecs.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { VideoStream, setDecoderStep } from '../../web/video-stream.js';
import { fletcher16, FLAG_KEYFRAME, VIDEO_HEADER_LEN } from '../../web/proto.js';

const decoders = [];
let supportWait = 0;
globalThis.VideoDecoder = class {
  constructor(init) {
    this.init = init;
    this.state = 'unconfigured';
    this.chunks = 0;
    decoders.push(this);
  }
  configure() { this.state = 'configured'; }
  decode() { this.chunks++; }
  close() { this.state = 'closed'; }
  static async isConfigSupported() {
    if (supportWait) await new Promise((r) => setTimeout(r, supportWait));
    return { supported: true };
  }
};
globalThis.EncodedVideoChunk = class {};

// A keyframe with an SPS, enough for ensureDecoder.
const KEY = new Uint8Array([0, 0, 0, 1, 0x67, 0x64, 0, 0x33, 0xac, 0, 0, 0, 1, 0x65, 0x88]);
const keyframe = () => ({ parts: [KEY], checksum: fletcher16(KEY), keyframe: true, hevc: false, captureUs: 1 });

function setup(extra = {}) {
  const log = { posts: [], logs: [], keyframes: 0, acks: [], firstFrames: 0 };
  const s = new VideoStream(0, {
    log: (level, msg) => log.logs.push(msg),
    post: (m) => log.posts.push(m),
    stats: { frames: 0, bytes: 0, dropped: 0, latencySamples: 0, latencySum: 0, latencyMax: 0 },
    hostNowUs: () => undefined,
    requestKeyframe: () => { log.keyframes++; },
    ack: (_, id) => log.acks.push(id),
    firstFrame: () => { log.firstFrames++; },
    ...extra,
  });
  return { s, log };
}

test('a decoder error is no connection problem: no status, and a keyframe brings it back', () => {
  setDecoderStep(0);
  const { s, log } = setup();
  s.decodeFrame(1, keyframe());
  decoders.at(-1).init.error(new Error('bad frame'));
  assert.deepEqual(log.posts.filter((m) => m.type === 'status'), []);
  assert.ok(log.logs.includes('decoder error detail'));
  assert.equal(s.decoder, undefined);
  assert.equal(s.waitingForKeyframe, true);
  s.decodeFrame(2, keyframe());
  assert.ok(s.decoder);
});

test('late word from a replaced decoder leaves the new one alone', () => {
  const { s, log } = setup();
  s.decodeFrame(1, keyframe());
  const old = decoders.at(-1);
  s.release();
  s.decodeFrame(2, keyframe());
  const current = s.decoder;
  assert.notEqual(current, old);
  old.init.error(new Error('queued before the swap'));
  assert.equal(s.decoder, current);
  // A picture from before it: closed, not drawn, and not this connection's first.
  let closed = false;
  old.init.output({ timestamp: 1, close() { closed = true; } });
  assert.ok(closed);
  assert.equal(log.firstFrames, 0);
});

test('the ladder takes one step when streams fail together', async () => {
  setDecoderStep(0);
  const a = setup();
  const b = setup();
  a.s.codec = b.s.codec = 'avc1.640033';
  supportWait = 5;
  await Promise.all([a.s.stepDownDecoder(), b.s.stepDownDecoder()]);
  supportWait = 0;
  assert.deepEqual([...a.log.posts, ...b.log.posts].filter((m) => m.type === 'decoderStep'), [{ type: 'decoderStep', step: 1 }]);
  setDecoderStep(0);
});

test('paused: what arrives is acknowledged but brings no decoder back, and asks for nothing', () => {
  let paused = false;
  const { s, log } = setup({ paused: () => paused });
  s.decodeFrame(1, keyframe());
  const made = decoders.length;
  s.release();
  paused = true;
  s.onFragment({ frameId: 9, fragIdx: 0, fragCount: 1, flags: FLAG_KEYFRAME, captureUs: 2, checksum: fletcher16(KEY) },
    new Uint8Array([...new Uint8Array(VIDEO_HEADER_LEN), ...KEY]));
  assert.equal(decoders.length, made);
  assert.equal(s.decoder, undefined);
  assert.deepEqual(log.acks, [9]);
  assert.equal(s.pending.size, 0);
  s.requestKeyframe();
  assert.equal(log.keyframes, 0);
  assert.equal(s.waitingForKeyframe, true);
});

test('the wait for a first picture counts from when it was asked for', () => {
  const { s, log } = setup({ nackOn: () => true, nack() {} });
  s.waitingSince = performance.now() - 5000; // the last session ended a while ago
  s.expectPicture();
  s.repair(0);
  assert.equal(log.keyframes, 0, 'too soon to ask');
  s.waitingSince = performance.now() - 1500;
  s.repair(0);
  assert.equal(log.keyframes, 1);
});

test('a decoder that takes frames and gives no picture is replaced, and a keyframe asked for', () => {
  setDecoderStep(0);
  const { s, log } = setup();
  s.decodeFrame(1, keyframe());
  const stalled = s.decoder;
  const fed = s.acks.values().next().value.at;
  s.checkStall(fed + 1000);
  assert.equal(s.decoder, stalled, 'still within the wait');
  s.checkStall(fed + 2500);
  assert.equal(s.decoder, undefined);
  assert.equal(stalled.state, 'closed');
  assert.equal(s.waitingForKeyframe, true);
  assert.equal(log.keyframes, 1);
  assert.ok(log.logs.includes('decoder error detail'));
  s.decodeFrame(2, keyframe());
  assert.ok(s.decoder && s.decoder !== stalled);
});

test('a decoder whose pictures come out is left alone', () => {
  const { s } = setup();
  s.decodeFrame(1, keyframe());
  const fed = s.acks.values().next().value.at;
  s.decoder.init.output({ timestamp: 1, close() {} });
  s.checkStall(fed + 5000);
  assert.ok(s.decoder);
});

// Another size (a zoom), so another SPS.
const KEY2 = Uint8Array.from(KEY, (b, i) => (i === 8 ? 0xad : b));
const keyframe2 = () => ({ ...keyframe(), parts: [KEY2], checksum: fletcher16(KEY2), captureUs: 2 });

test('frames a replaced decoder still had say nothing about the new one', () => {
  setDecoderStep(0);
  const { s, log } = setup();
  s.decodeFrame(1, keyframe()); // never comes out: the next size replaces its decoder
  s.decodeFrame(2, keyframe2());
  const current = s.decoder;
  current.init.output({ timestamp: 2, close() {} });
  s.checkStall(performance.now() + 5000);
  assert.equal(s.decoder, current);
  assert.equal(log.keyframes, 0);
  // Nor after the tab was hidden with a frame in the decoder.
  s.decodeFrame(3, keyframe());
  s.release();
  assert.equal(s.acks.size, 0);
});

test('a frame the decoder skipped is no stall once a later one is drawn', () => {
  setDecoderStep(0);
  const { s } = setup();
  s.decodeFrame(1, keyframe());
  s.decodeFrame(2, { ...keyframe(), captureUs: 2 });
  const { decoder } = s;
  decoder.init.output({ timestamp: 2, close() {} });
  s.checkStall(performance.now() + 5000);
  assert.equal(s.decoder, decoder);
});

// A canvas that can lose the GPU, as an OffscreenCanvas does.
const fakeCanvas = () => {
  const canvas = new EventTarget();
  canvas.getContext = () => ({ canvas, drawImage() {} });
  return canvas;
};

test('a canvas that lost the GPU is replaced, once, and the new one gets a picture', () => {
  const { s, log } = setup();
  const lost = () => log.posts.filter((m) => m.type === 'canvasLost');
  const old = fakeCanvas();
  s.setCanvas(old);
  assert.equal(log.keyframes, 0);
  old.dispatchEvent(new Event('contextlost'));
  assert.equal(lost().length, 0, 'not while the GPU is away');
  old.dispatchEvent(new Event('contextrestored'));
  old.dispatchEvent(new Event('contextrestored'));
  assert.deepEqual(lost(), [{ type: 'canvasLost', stream: 0 }]);
  assert.equal(s.ctx, undefined);
  assert.equal(log.keyframes, 0, 'nothing to draw it on yet');
  const fresh = fakeCanvas();
  s.setCanvas(fresh);
  assert.equal(s.ctx.canvas, fresh);
  assert.equal(log.keyframes, 1);
});

test('a canvas whose GPU is never said to be back is replaced anyway', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { s, log } = setup();
  const old = fakeCanvas();
  s.setCanvas(old);
  old.dispatchEvent(new Event('contextlost'));
  t.mock.timers.tick(2500);
  assert.equal(log.posts.filter((m) => m.type === 'canvasLost').length, 1);
});
