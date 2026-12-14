// Owns the WebTransport session, frame reassembly, WebCodecs decode and drawing,
// so none of the video path touches the main thread.

import {
  AUDIO_HEADER_LEN, KIND_AUDIO, KIND_AUDIO_OPUS, KIND_KEYFRAME_REQUEST, KIND_PONG, KIND_VIDEO, micPacket, ping, readAudioHeader, readPong, readVideoHeader, KIND_CURSOR, readCursor, frameAck, KIND_NACK, nack,
} from './proto.js';
import { VideoStream, probeCodecs, probeDecoders, setDecoderStep } from './video-stream.js';
import { RtcTransport } from './rtc-transport.js';
import { BenchProbe } from './bench.js';

const PING_INTERVAL_MS = 500;
const CLOCK_SAMPLES = 16;
const RECONNECT_MIN_MS = 250;
const RECONNECT_MAX_MS = 5000;
// Pongs arrive every PING_INTERVAL_MS, so this long without any datagram means the
// session is dead even if the transport hasn't noticed (e.g. after iPadOS suspends the tab).
const SILENCE_TIMEOUT_MS = 3000;
// Until the first picture: reconnecting only restarts a large keyframe that's on its way.
const FIRST_SILENCE_TIMEOUT_MS = 10000;
const NACK_TICK_MS = 20;
const MIC_AFTER_MS = 500;
const SOUND_WAIT_MS = 6000;
// A transport can hang in its handshake without ever failing. Remote access takes longer:
// rtc.js bounds its own signalling and connecting, at about 50 s in all.
const CONNECT_TIMEOUT_MS = 20_000;
const REMOTE_CONNECT_TIMEOUT_MS = 60_000;

const log = (level, msg, data) => self.postMessage({ type: 'log', level, msg, data });
self.addEventListener('unhandledrejection', (e) =>
  log('error', `worker unhandled rejection: ${e.reason?.message ?? e.reason}`, { stack: e.reason?.stack }));

const STREAM_INPUT = 0x49; // 'I'
const STREAM_FILE = 0x46; // 'F'
const STREAM_LOSSLESS = 0x50; // 'P': a lossless picture (sharp text)
const STREAM_CLIPBOARD = 0x43; // 'C': a clipboard with an image, either way
const encoder = new TextEncoder();
const textDecoder = new TextDecoder();

let url;
let certHash;
let token;
let device; // e.g. "Safari on iPad", shown on the host
let rtcPort; // remote access: WebRTC over the main thread instead of WebTransport
let link; // magic link code; traded for a guest pass on first sign-in
let grant; // a secret the owner's passkey can vouch for (remote access, see accountPasskey)
let pass; // guest pass
let wideColor = false; // the screen shows Display P3: draw video in it
// This viewer draws the host's pointer itself (cursor.js), offered in hello.
let localCursor = false;
let codecs = ['h264']; // what this browser decodes, offered in hello (HEVC if hardware, Opus)
// The host turned this viewer away, so don't knock again on our own: 'token' (wait for a
// new one) or 'owner' (the person at the computer said no; asking again is the user's call).
let refused;
let controlWriter;
let audioPort; // MessagePort of the main thread's AudioWorkletNode
let audioOn = false;
let visible = true;
let audioPackets = 0;
let audioLost = 0;
let lastAudioSeq;
let audioUnderruns = 0;
let audioPeak = 0; // 0..32768, since the last stats
let audioCodec = ''; // 'pcm' or 'opus': what the host sends
let opusDecoder; // WebCodecs AudioDecoder for KIND_AUDIO_OPUS
let micOn = false;
let micSeq = 0;
let micIn; // MessagePort of the main thread's mic worklet
let transport;
let lastRxMs = 0;
let kill; // ends the current session's read loop even if the transport never reports closing
let wake; // resolves the reconnect backoff early
let aborted = false; // this session or attempt was ended on purpose: see endAttempt
let attemptAt = 0; // when this attempt started
let datagramWriter;
let inputWriter;
let bench; // BenchProbe, when the page asked for it (bench/ only)
let sawFrame = false; // this connection has drawn a picture
let soundWaiting = false; // sound and the mic start after the first picture
let connectedAt = 0;
const controlBytes = {}; // for the log: what came on the control stream before the picture
let nackOn = false; // this host sends lost fragments again when asked

// Host clock offset (µs), taken from the lowest-RTT recent ping.
const clockSamples = [];
let clockOffsetUs = 0;
// Until the first pong, the host clock offset is unknown and latency can't be measured.
let clockSynced = false;
let rttMs = 0;

const stats = { frames: 0, bytes: 0, latencySamples: 0, latencySum: 0, latencyMax: 0, dropped: 0, lossless: 0 };

const streamEnv = {
  log,
  post: (msg) => self.postMessage(msg),
  stats,
  hostNowUs: () => (clockSynced ? performance.now() * 1000 + clockOffsetUs : undefined),
  // Bench only: the first stream's frames go to the probe before they're closed.
  probe: (index, frame, hostNowUs) => {
    if (bench && index === 0) bench.read(frame, hostNowUs);
  },
  // The first picture of this connection.
  paused: () => !visible,
  firstFrame: () => {
    if (sawFrame) return;
    sawFrame = true;
    self.postMessage({ type: 'firstFrame' });
    startSound();
  },
  nackOn: () => nackOn,
  nack: (index, frameId, fragments) => datagramWriter?.write(nack(index, frameId, fragments)).catch(() => {}),
  requestKeyframe: (index) => datagramWriter?.write(new Uint8Array([KIND_KEYFRAME_REQUEST, index])).catch(() => {}),
  // Over WebTransport, or the WebRTC data channel (RtcTransport's datagrams).
  ack: (index, frameId, waitMs) => datagramWriter?.write(frameAck(index, frameId, waitMs)).catch(() => {}),
};
const streams = []; // VideoStream per host stream number
let streamCount = Infinity; // how many of them the host is sending, once main.js has said
function videoStream(index) {
  return (streams[index] ??= new VideoStream(index, streamEnv));
}

self.onmessage = async ({ data }) => {
  if (data.type === 'init') {
    ({ url, certHash, token, link, pass, grant, rtcPort, device } = data);
    localCursor = Boolean(data.localCursor);
    wideColor = Boolean(data.wideColor);
    setDecoderStep(data.decoderStep ?? 0);
    if (data.bench) bench = new BenchProbe();
    await probeDecoders(log, undefined, data.decoder ?? null);
    codecs = await probeCodecs();
    // Opus system audio (~100 kbps instead of 1.5 Mbps of PCM) where WebCodecs decodes it;
    // without AudioDecoder (Safari < 26) the host keeps sending PCM.
    if (await decodesOpus()) codecs.push('opus');
    codecs.push('nack'); // Asks for lost fragments again instead of whole new keyframes.
    // Lossless pictures (sharp text) over RTP video, drawn by main.js (rtp-lossless.js).
    if (data.rtpLossless) codecs.push('rtp-lossless');
    setInterval(() => datagramWriter?.write(ping(performance.now())).catch(() => {}), PING_INTERVAL_MS);
    setInterval(tick, 1000);
    setInterval(() => {
      if (!visible) return;
      for (let i = 0; i < streams.length && i < streamCount; i++) {
        streams[i]?.checkStall();
        if (nackOn) streams[i]?.repair(rttMs);
      }
    }, NACK_TICK_MS);
    run();
  } else if (data.type === 'certHash') {
    // The host's self-signed WebTransport certificate was replaced (main.js refetched it).
    certHash = data.certHash;
    wake?.();
  } else if (data.type === 'canvas') {
    videoStream(data.stream).setCanvas(data.canvas, wideColor);
  } else if (data.type === 'streams') {
    // Streams the host no longer sends give up their decoders, and stop asking for pictures.
    streamCount = data.count;
    for (const s of streams.slice(data.count)) s?.release();
  } else if (data.type === 'input') {
    inputWriter?.write(data.bytes).catch(() => {});
  } else if (data.type === 'control') {
    sendControl(data.msg);
  } else if (data.type === 'localCursor') {
    if (localCursor === data.on) return;
    localCursor = data.on;
    sendControl({ t: 'localCursor', on: localCursor });
  } else if (data.type === 'sendFile') {
    startUpload(`${Date.now()}-${data.file.name}`, data.file, data.dir, { key: randomKey(), offset: 0 });
  } else if (data.type === 'sendClipFiles') {
    sendClipFiles(data.files).catch((e) => {
      log('error', `paste files failed: ${e.message ?? e}`);
      self.postMessage({ type: 'fileFailed', id: 'clip', name: 'pasted files', direction: 'up', reason: e.message ?? String(e) });
    });
  } else if (data.type === 'sendClipboard') {
    sendClipboard(data.clip).catch((e) => log('error', `send clipboard failed: ${e.message ?? e}`));
  } else if (data.type === 'switchHost') {
    url = data.url;
    refused = undefined;
    // End the session or attempt in progress (it may still be on its way to the old host);
    // the reconnect loop picks up the new URL immediately.
    endAttempt('switching machine');
    wake?.();
  } else if (data.type === 'token') {
    token = data.token;
    refused = undefined;
    endAttempt('new token');
    wake?.();
  } else if (data.type === 'visible') {
    setVisible(data.visible);
  } else if (data.type === 'audioPort') {
    audioPort = data.port;
    // Underruns are normal when a sound ends; count them for the stats instead of logging.
    audioPort.onmessage = ({ data: m }) => { audioUnderruns = m.underruns; };
  } else if (data.type === 'micPort') {
    // 5 ms mono packets from the main thread's mic worklet, sent as datagrams.
    stopMicPort();
    micIn = data.port;
    micIn.onmessage = ({ data: pcm }) => {
      if (!micOn || !datagramWriter) return;
      const captureUs = clockSynced ? performance.now() * 1000 + clockOffsetUs : 0;
      micSeq = (micSeq + 1) >>> 0;
      datagramWriter.write(micPacket(micSeq, captureUs, 1, new Int16Array(pcm))).catch(() => {});
    };
  } else if (data.type === 'mic') {
    micOn = data.on;
    if (!micOn) stopMicPort();
    sendControl({ t: 'mic', on: micOn });
  } else if (data.type === 'audioToggle') {
    audioOn = !audioOn;
    sendControl({ t: 'audio', on: audioOn });
    self.postMessage({ type: 'audio', on: audioOn });
  } else if (data.type === 'askAgain') {
    refused = undefined;
    wake?.();
  } else if (data.type === 'leave') {
    leaving = true;
    endAttempt('page closing');
  } else if (data.type === 'suspend') {
    // Another tab of this browser shows this computer now: stay off until told otherwise.
    suspended = true;
    endAttempt('another tab took over');
  } else if (data.type === 'resume') {
    suspended = false;
    wake?.();
  } else if (data.type === 'wake') {
    leaving = false;
    // Tab became visible or network came back: skip the remaining backoff, and drop a
    // session that went quiet while suspended instead of waiting for the watchdog.
    if (transport && performance.now() - lastRxMs > PING_INTERVAL_MS * 2) kill?.('woke with a stale session');
    wake?.();
  }
};

// The page is going away (reload, navigation): close the session now rather than leave
// the host to notice, and don't reconnect unless the page comes back (bfcache).
let leaving = false;
let suspended = false;

/** What keeps this viewer from connecting: a status to show ('' for none), or undefined if nothing. */
function heldBack() {
  if (leaving || suspended) return '';
  // After a rejection, retrying would only be rejected again; wait for a new token.
  if (refused === 'token') return 'waiting for access token';
  if (refused === 'owner') return 'not let in';
}

/** Ends the session, or the attempt at one, on purpose: not a failure, and no retry delay. */
function endAttempt(reason) {
  aborted = true;
  kill?.(reason);
  try { transport?.close(); } catch {}
}

async function run() {
  let delay = RECONNECT_MIN_MS;
  for (;;) {
    // Asked again after every wake: any of these can change while another one holds.
    for (let why = heldBack(); why !== undefined; why = heldBack()) {
      if (why) self.postMessage({ type: 'status', text: why });
      await new Promise((resolve) => { wake = resolve; });
    }
    try {
      await connect();
      delay = RECONNECT_MIN_MS;
      self.postMessage({ type: 'status', level: 'warn', text: 'disconnected, reconnecting…' });
    } catch (e) {
      if (aborted) self.postMessage({ type: 'status', level: 'warn', text: 'disconnected, reconnecting…' });
      else self.postMessage({ type: 'status', level: 'error', text: `connection failed: ${e.message ?? e}, retrying…` });
    }
    const again = aborted;
    resetSession();
    if (again) {
      delay = RECONNECT_MIN_MS;
      continue;
    }
    await new Promise((resolve) => {
      wake = resolve;
      setTimeout(resolve, delay);
    });
    wake = undefined;
    delay = Math.min(delay * 2, RECONNECT_MAX_MS);
  }
}

function resetSession() {
  kill = undefined;
  try { transport?.close(); } catch {}
  transport = datagramWriter = inputWriter = controlWriter = undefined;
  // Their decoders too: what's still queued in one is the old session's picture.
  for (const s of streams) s?.release();
  clockSamples.length = 0;
  clockSynced = false;
  clearStats();
}

function clearStats() {
  Object.assign(stats, { frames: 0, bytes: 0, latencySamples: 0, latencySum: 0, latencyMax: 0, dropped: 0, lossless: 0 });
}

function stopMicPort() {
  // Lets its worklet stop: a stopped microphone still feeds it silence.
  micIn?.postMessage('stop');
  micIn?.close();
  micIn = undefined;
}

/** Resolves when the session ends; throws if it never came up. */
async function connect() {
  const options = certHash
    ? { serverCertificateHashes: [{ algorithm: 'sha-256', value: new Uint8Array(certHash) }] }
    : {};
  log('info', 'connecting', rtcPort ? { remote: true } : { url, pinned: !!certHash });
  aborted = false;
  attemptAt = performance.now();
  transport = rtcPort ? new RtcTransport(rtcPort) : new WebTransport(url, options);
  const session = transport;
  // Ended on purpose while it was coming up: nothing more goes to this host.
  const stillWanted = () => { if (aborted) throw new Error('attempt ended'); };
  session.closed.catch(() => {});
  await session.ready;
  stillWanted();
  lastRxMs = performance.now();
  sawFrame = false;
  nackOn = false;
  log('info', 'transport ready', {
    createWritable: typeof transport.datagrams.createWritable === 'function',
    writable: !!transport.datagrams.writable,
    maxDatagramSize: transport.datagrams.maxDatagramSize,
  });
  self.postMessage({ type: 'status', text: 'connected' });
  self.postMessage({ type: 'connected' });

  // Current spec (Safari) uses createWritable(); Chromium still exposes `writable`.
  const writable = transport.datagrams.createWritable?.() ?? transport.datagrams.writable;
  datagramWriter = writable.getWriter();
  // Sync the clock right away instead of waiting for the ping interval.
  datagramWriter.write(ping(performance.now())).catch(() => {});

  // Control stream first: the host ignores everything else until hello is accepted.
  const control = await transport.createBidirectionalStream();
  stillWanted();
  controlWriter = control.writable.getWriter();
  sendControl({ t: 'hello', token, link, pass, grant, device, codecs, ua: navigator.userAgent, cursor: localCursor, acks: true });
  soundWaiting = audioOn || micOn;
  connectedAt = performance.now();
  if (!visible) sendControl({ t: 'video', on: false });
  readControl(control.readable, session).catch((e) => log('warn', `control read ended: ${e.message ?? e}`));

  const inputStream = await transport.createUnidirectionalStream();
  stillWanted();
  inputWriter = inputStream.getWriter();
  inputWriter.write(new Uint8Array([STREAM_INPUT]));
  acceptIncoming(transport).catch(() => {});

  const reader = transport.datagrams.readable.getReader();
  const killed = new Promise((resolve) => { kill = resolve; });
  for (;;) {
    let result;
    try {
      result = await Promise.race([reader.read(), killed.then((reason) => ({ killed: reason }))]);
    } catch (e) {
      log('warn', `datagram read ended: ${e.message ?? e}`);
      break;
    }
    if (result.killed) {
      log('warn', `session killed: ${result.killed}`);
      reader.releaseLock?.();
      break;
    }
    const { value, done } = result;
    if (done) break;
    lastRxMs = performance.now();
    const view = new DataView(value.buffer, value.byteOffset, value.byteLength);
    const kind = view.getUint8(0);
    if (kind === KIND_VIDEO) {
      const h = readVideoHeader(view);
      videoStream(h.stream).onFragment(h, value);
    }
    else if (kind === KIND_AUDIO) onAudio(view, value);
    else if (kind === KIND_AUDIO_OPUS) onOpus(view, value);
    else if (kind === KIND_PONG) onPong(view);
    else if (kind === KIND_CURSOR && value.byteLength >= 16) self.postMessage({ type: 'cursor', pos: readCursor(view) });
    else if (kind === KIND_NACK) streams[view.getUint8(1)]?.frameGone(view.getUint32(4, true));
  }
}

/**
 * iPadOS has few hardware decoders; a hidden tab gives its up and pauses video on the
 * host, then resumes from a fresh keyframe when shown again.
 */
function setVisible(next) {
  if (next === visible) return;
  visible = next;
  // Hidden: decoders go. Shown again: wait for the picture from now.
  for (const s of streams) {
    if (visible) s?.reset();
    else s?.release();
  }
  sendControl({ t: 'video', on: visible });
  log('info', `video ${visible ? 'resumed' : 'paused'} (tab ${visible ? 'visible' : 'hidden'})`);
}

function sendControl(msg) {
  if (!controlWriter) return;
  const body = encoder.encode(JSON.stringify(msg));
  const frame = new Uint8Array(4 + body.length);
  new DataView(frame.buffer).setUint32(0, body.length, true);
  frame.set(body, 4);
  controlWriter.write(frame).catch(() => {});
}

/** Reads exactly `n` bytes from a byte-stream reader, buffering leftovers. */
function byteReader(readable) {
  const reader = readable.getReader();
  let buf = new Uint8Array(0);
  return {
    async read(n) {
      while (buf.length < n) {
        const { value, done } = await reader.read();
        if (done) return undefined;
        const next = new Uint8Array(buf.length + value.length);
        next.set(buf);
        next.set(value, buf.length);
        buf = next;
      }
      const out = buf.slice(0, n);
      buf = buf.slice(n);
      return out;
    },
    /** Yields whatever is buffered, then the rest of the stream as-is. */
    async *rest() {
      if (buf.length) yield buf;
      buf = new Uint8Array(0);
      for (;;) {
        const { value, done } = await reader.read();
        if (done) return;
        yield value;
      }
    },
  };
}

async function readControl(readable, session) {
  const r = byteReader(readable);
  for (;;) {
    const len = await r.read(4);
    if (!len) return;
    const body = await r.read(new DataView(len.buffer).getUint32(0, true));
    if (!body) return;
    const msg = JSON.parse(textDecoder.decode(body));
    // From a session that has been left: it says nothing about the one that follows.
    if (session !== transport || aborted) return;
    if (msg.t === 'pass') {
      // The link is used up; reconnects sign in with the pass.
      pass = msg.pass;
      link = undefined;
    }
    if (msg.t === 'denied') refused = 'owner';
    if (msg.t === 'error' && msg.msg === 'unauthorized') {
      refused = 'token';
      link = undefined;
      pass = undefined;
      self.postMessage({ type: 'unauthorized' });
    }
    if (!sawFrame) controlBytes[msg.t] = (controlBytes[msg.t] ?? 0) + body.byteLength;
    if (msg.t === 'welcome') {
      nackOn = Boolean(msg.features?.nack);
      for (const s of streams) s?.expectPicture();
      if (msg.features?.resume) resumeTransfers();
    }
    if (msg.t === 'uploadStatus') {
      const u = pausedUploads.get(msg.key);
      if (u) {
        pausedUploads.delete(msg.key);
        startUpload(u.id, u.file, u.dir, { key: msg.key, offset: msg.have });
      }
      continue;
    }
    self.postMessage({ type: 'control', msg });
  }
}

/** Files pasted on this device: sent, then put on the computer's clipboard and pasted. */
async function sendClipFiles(files) {
  const batch = Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => b.toString(16).padStart(2, '0')).join('');
  for (const [i, file] of files.entries()) await sendFile(`${Date.now()}-${i}-${file.name}`, file, undefined, batch);
  sendControl({ t: 'clipboardFiles', batch, count: files.length, paste: true });
}

// Transfers cut off by a lost connection, carried on in the next session: uploads by
// their key (the host says how much arrived), file-browser downloads by their path.
const pausedUploads = new Map();
const pausedDownloads = new Map();

function randomKey() {
  return Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => b.toString(16).padStart(2, '0')).join('');
}

function resumeTransfers() {
  for (const [key, u] of pausedUploads) sendControl({ t: 'uploadStatus', key, name: u.file.name, ...(u.dir != null && { dir: u.dir }) });
  for (const [path, d] of pausedDownloads) sendControl({ t: 'filesFetch', path, offset: d.got });
}

/** Sends a picked file; if the connection drops, it waits for the next one. */
function startUpload(id, file, dir, resume) {
  const session = transport;
  sendFile(id, file, dir, undefined, resume).catch(async (e) => {
    // A session that's gone (rather than a refusal) is worth waiting out.
    const gone = !session || session !== transport || (await Promise.race([session.closed.then(() => true, () => true), new Promise((r) => setTimeout(() => r(false), 1000))]));
    if (gone && !aborted) {
      pausedUploads.set(resume.key, { id, file, dir });
      self.postMessage({ type: 'filePaused', id, name: file.name, direction: 'up' });
      return;
    }
    log('error', `send file failed: ${e.message ?? e}`);
    self.postMessage({ type: 'fileFailed', id, name: file.name, direction: 'up', reason: e.message ?? String(e) });
  });
}

async function sendFile(id, file, dir, clip, resume) {
  if (!transport) throw new Error('not connected');
  // `dir`: the file browser's folder (relative to the home folder) instead of Downloads.
  // `clip`: one of a batch of pasted files (sendClipFiles).
  // `resume`: this upload's key, and where to start (a cut-off upload carrying on).
  const offset = resume?.offset ?? 0;
  const header = encoder.encode(
    JSON.stringify({ name: file.name, size: file.size - offset, ...(dir != null && { dir }), ...(clip && { clip }), ...(resume && { resume: resume.key, offset }) }),
  );
  const prefix = new Uint8Array(5 + header.length);
  prefix[0] = STREAM_FILE;
  new DataView(prefix.buffer).setUint32(1, header.length, true);
  prefix.set(header, 5);

  const stream = await transport.createUnidirectionalStream();
  const writer = stream.getWriter();
  await writer.write(prefix);
  const reader = (offset ? file.slice(offset) : file).stream().getReader();
  let sent = offset;
  let lastReport = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      await writer.write(value);
      sent += value.byteLength;
      if (performance.now() - lastReport > 200) {
        lastReport = performance.now();
        self.postMessage({ type: 'fileProgress', id, name: file.name, done: sent, total: file.size, direction: 'up' });
      }
    }
    await writer.close();
  } catch (e) {
    writer.abort(e).catch(() => {});
    throw e;
  }
  self.postMessage({ type: 'fileProgress', id, name: file.name, done: file.size, total: file.size, direction: 'up' });
  log('info', 'file sent', { name: file.name, size: file.size });
}

async function acceptIncoming(t) {
  const reader = t.incomingUnidirectionalStreams.getReader();
  for (;;) {
    const { value: stream, done } = await reader.read();
    if (done) return;
    receiveStream(stream).catch((e) => log('error', `receive stream failed: ${e.message ?? e}`));
  }
}

async function receiveStream(readable) {
  const r = byteReader(readable);
  const tag = await r.read(1);
  if (tag?.[0] === STREAM_FILE) return receiveFile(r);
  if (tag?.[0] === STREAM_LOSSLESS) return receiveLossless(r);
  if (tag?.[0] === STREAM_CLIPBOARD) return receiveClipboard(r);
}

/** The host clipboard's image, asked for with `clipboardImage`: header, then a PNG. */
async function receiveClipboard(r) {
  const len = await r.read(4);
  const header = JSON.parse(textDecoder.decode(await r.read(new DataView(len.buffer).getUint32(0, true))));
  const chunks = [];
  for await (const chunk of r.rest()) chunks.push(chunk);
  const image = new Blob(chunks, { type: header.mime || 'image/png' });
  if (image.size !== header.size) throw new Error(`clipboard image: got ${image.size} of ${header.size} bytes`);
  self.postMessage({ type: 'clipboardImage', image, id: header.id });
}

/** A clipboard with an image, to the host (and pasted there with `paste`). */
async function sendClipboard({ text = '', html, image, paste = false }) {
  if (!transport) throw new Error('not connected');
  const header = encoder.encode(JSON.stringify({ text, html, mime: image.type, size: image.size, paste }));
  const prefix = new Uint8Array(5 + header.length);
  prefix[0] = STREAM_CLIPBOARD;
  new DataView(prefix.buffer).setUint32(1, header.length, true);
  prefix.set(header, 5);
  const stream = await transport.createUnidirectionalStream();
  const writer = stream.getWriter();
  await writer.write(prefix);
  await writer.write(new Uint8Array(await image.arrayBuffer()));
  await writer.close();
  log('info', 'clipboard image sent', { size: image.size, type: image.type, paste });
}

/** A lossless picture of part of a stream: header (x, y, w, h of fw × fh), then a PNG. */
async function receiveLossless(r) {
  const len = await r.read(4);
  const h = JSON.parse(textDecoder.decode(await r.read(new DataView(len.buffer).getUint32(0, true))));
  const chunks = [];
  for await (const chunk of r.rest()) chunks.push(chunk);
  const stream = streams[h.stream];
  // Video as RTP (named by `rtp`): shown over the <video> by main.js, not on a canvas here.
  if (h.rtp !== undefined) {
    const bitmap = await createImageBitmap(new Blob(chunks, { type: 'image/png' }));
    self.postMessage({ type: 'lossless', h, bitmap }, [bitmap]);
    return;
  }
  if (!stream) return;
  const bitmap = await createImageBitmap(new Blob(chunks, { type: 'image/png' }));
  if (!stream.onLossless(h, bitmap)) {
    sendControl({ t: 'losslessReset' });
    return;
  }
  stats.lossless++;
  // One pixel of what's now on screen, so tests can check it's exact.
  const cx = h.x + (h.w >> 1);
  const cy = h.y + (h.h >> 1);
  const scale = stream.ctx.canvas.width / h.fw;
  const [red, green, blue] = stream.ctx.getImageData(Math.floor(cx * scale), Math.floor(cy * scale), 1, 1).data;
  log('info', 'lossless refresh', { stream: h.stream, x: h.x, y: h.y, w: h.w, h: h.h, fw: h.fw, fh: h.fh, pixel: [cx, cy, red, green, blue] });
}

async function receiveFile(r) {
  const len = await r.read(4);
  const header = JSON.parse(textDecoder.decode(await r.read(new DataView(len.buffer).getUint32(0, true))));
  // The rest of a file-browser download that was cut off: added to what came before.
  const before = header.offset ? pausedDownloads.get(header.fetch) : undefined;
  if (header.offset && before?.got !== header.offset) throw new Error(`${header.name}: unexpected continuation`);
  pausedDownloads.delete(header.fetch);
  const id = before?.id ?? `${Date.now()}-${header.name}`;
  const chunks = before?.chunks ?? [];
  const total = (header.offset ?? 0) + header.size;
  let got = header.offset ?? 0;
  let lastReport = 0;
  const session = transport;
  try {
    for await (const chunk of r.rest()) {
      chunks.push(chunk);
      got += chunk.byteLength;
      if (performance.now() - lastReport > 200) {
        lastReport = performance.now();
        self.postMessage({ type: 'fileProgress', id, name: header.name, done: got, total: header.streamed ? null : total, direction: 'down' });
      }
    }
    // A folder zipped on the fly has no size up front: it's whole if it ends with the zip's
    // end record (a broken remote stream just ends early).
    if (header.streamed ? !endsLikeZip(chunks) : got !== total) throw new Error(`${header.name}: cut short after ${got} bytes`);
  } catch (e) {
    const gone = session !== transport || (await Promise.race([session.closed.then(() => true, () => true), new Promise((r) => setTimeout(() => r(false), 1000))]));
    if (header.fetch && !header.streamed && gone && !aborted) {
      pausedDownloads.set(header.fetch, { id, chunks, got });
      self.postMessage({ type: 'filePaused', id, name: header.name, direction: 'down' });
      return;
    }
    self.postMessage({ type: 'fileFailed', id, name: header.name, direction: 'down', reason: e.message ?? String(e) });
    throw e;
  }
  const file = new File(chunks, header.name);
  self.postMessage({ type: 'fileReceived', id, file });
  log('info', 'file received', { name: header.name, size: got });
}

/** The last 22 bytes start the zip's end-of-central-directory record (no comment). */
function endsLikeZip(chunks) {
  const tail = new Uint8Array(22);
  let need = 22;
  for (let i = chunks.length - 1; i >= 0 && need; i--) {
    const c = chunks[i];
    const n = Math.min(need, c.byteLength);
    tail.set(c.subarray(c.byteLength - n), need - n);
    need -= n;
  }
  return !need && tail[0] === 0x50 && tail[1] === 0x4b && tail[2] === 5 && tail[3] === 6;
}

function countAudio(seq, codec) {
  if (codec !== audioCodec) lastAudioSeq = undefined;
  audioCodec = codec;
  if (lastAudioSeq !== undefined && seq !== ((lastAudioSeq + 1) >>> 0)) audioLost++;
  lastAudioSeq = seq;
  audioPackets++;
}

function onAudio(view, bytes) {
  if (!audioPort || !audioOn) return;
  countAudio(view.getUint32(4, true), 'pcm');
  // Copy into a fresh, aligned buffer and hand it over without another copy.
  const pcm = bytes.slice(AUDIO_HEADER_LEN).buffer;
  // The loudest sample since the last stats (silence still comes as packets).
  const samples = new Int16Array(pcm);
  for (let i = 0; i < samples.length; i++) {
    const v = Math.abs(samples[i]);
    if (v > audioPeak) audioPeak = v;
  }
  audioPort.postMessage({ pcm, channels: view.getUint8(1) }, [pcm]);
}

const OPUS_CONFIG = { codec: 'opus', sampleRate: 48000, numberOfChannels: 2 };

async function decodesOpus() {
  if (typeof AudioDecoder === 'undefined') return false;
  const { supported } = await AudioDecoder.isConfigSupported(OPUS_CONFIG).catch(() => ({}));
  return Boolean(supported);
}

/** One Opus packet: decoded by WebCodecs, played by the same worklet as PCM. */
function onOpus(view, bytes) {
  if (!audioPort || !audioOn) return;
  const h = readAudioHeader(view);
  countAudio(h.seq, 'opus');
  if (opusDecoder?.state !== 'configured') {
    opusDecoder = new AudioDecoder({
      output: playDecoded,
      error: (e) => {
        log('warn', `opus decoder error: ${e.message ?? e}`);
        // Made afresh on the next packet.
        opusDecoder = undefined;
      },
    });
    opusDecoder.configure(OPUS_CONFIG);
  }
  // A decoder that has fallen behind only adds delay: skip until it catches up.
  if (opusDecoder.decodeQueueSize > 10) return;
  try {
    // Every Opus packet decodes on its own.
    opusDecoder.decode(new EncodedAudioChunk({ type: 'key', timestamp: h.captureUs, data: bytes.subarray(AUDIO_HEADER_LEN) }));
  } catch (e) {
    log('warn', `opus decode failed: ${e.message ?? e}`);
    opusDecoder = undefined;
  }
}

function playDecoded(audio) {
  const frames = audio.numberOfFrames;
  // f32-planar is the one format every browser must convert to.
  const planes = [];
  for (let c = 0; c < Math.min(audio.numberOfChannels, 2); c++) {
    const plane = new Float32Array(frames);
    audio.copyTo(plane, { planeIndex: c, format: 'f32-planar' });
    planes.push(plane);
  }
  audio.close();
  if (!audioPort || !audioOn || !planes.length) return;
  for (const plane of planes) {
    for (let i = 0; i < plane.length; i++) {
      const v = Math.abs(plane[i]) * 32768;
      if (v > audioPeak) audioPeak = v;
    }
  }
  audioPort.postMessage({ planes }, planes.map((p) => p.buffer));
}

function onPong(view) {
  const now = performance.now();
  const { clientMs, hostUs } = readPong(view);
  const rtt = now - clientMs;
  clockSamples.push({ rtt, offsetUs: hostUs - ((clientMs + now) / 2) * 1000 });
  if (clockSamples.length > CLOCK_SAMPLES) clockSamples.shift();
  const best = clockSamples.reduce((a, b) => (b.rtt < a.rtt ? b : a));
  clockOffsetUs = best.offsetUs;
  clockSynced = true;
  rttMs = rtt;
}

/** Sound, then the mic a moment later: after the picture, which needs the link more. */
function startSound() {
  if (!soundWaiting) return;
  soundWaiting = false;
  if (audioOn) sendControl({ t: 'audio', on: true });
  if (micOn) setTimeout(() => sendControl({ t: 'mic', on: micOn }), MIC_AFTER_MS);
}

function tick() {
  // A page that isn't showing never gets a picture: don't keep sound waiting for it.
  if (soundWaiting && performance.now() - connectedAt > SOUND_WAIT_MS) startSound();
  // Still coming up after all this time: give up on this attempt.
  if (transport && !kill && performance.now() - attemptAt > (rtcPort ? REMOTE_CONNECT_TIMEOUT_MS : CONNECT_TIMEOUT_MS)) {
    log('warn', 'connection attempt timed out');
    attemptAt = performance.now();
    try { transport.close(); } catch {}
  }
  if (!sawFrame && transport && visible && streams[0] && streamCount > 0) log('info', 'waiting for first picture', { rtt: Math.round(rttMs), control: controlBytes, ...streams[0].waitingState() });
  const silence = sawFrame ? SILENCE_TIMEOUT_MS : FIRST_SILENCE_TIMEOUT_MS;
  if (kill && performance.now() - lastRxMs > silence) {
    kill(`no data for ${silence} ms`);
    kill = undefined;
  }
  reportStats();
}

function reportStats() {
  // Feeds the host's adaptive bitrate. Hidden tabs decode nothing, so they don't report.
  if (visible && (stats.frames || stats.dropped)) {
    sendControl({
      t: 'netStats',
      dropped: stats.dropped,
      frames: stats.frames,
      latency_ms: stats.latencySamples ? stats.latencySum / stats.latencySamples : null,
      // How much of the allowance was used: the host only raises it when it's needed.
      received_bps: stats.bytes * 8,
    });
  }
  self.postMessage({
    type: 'stats',
    fps: stats.frames,
    mbps: (stats.bytes * 8) / 1e6,
    latencyAvg: stats.latencySamples ? stats.latencySum / stats.latencySamples : 0,
    latencyMax: stats.latencyMax,
    rtt: rttMs,
    dropped: stats.dropped,
    audioPackets,
    audioLost,
    audioUnderruns,
    audioPeak: audioPeak / 32768,
    audioCodec,
    lossless: stats.lossless,
    // Showing a lossless picture now (until the screen changes).
    holding: streams.some((v) => v?.holding),
  });
  if (bench) {
    self.postMessage({
      type: 'bench', ...bench.flush(), fps: stats.frames, mbps: (stats.bytes * 8) / 1e6, dropped: stats.dropped,
      glassLatency: stats.latencySamples ? stats.latencySum / stats.latencySamples : null, rtt: rttMs,
    });
  }
  audioPackets = 0;
  audioLost = 0;
  audioPeak = 0;
  clearStats();
}
