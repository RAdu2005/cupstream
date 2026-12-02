import { delayFromServerMs, formatBytes, ratesOf, readSample } from './nerdStats';

/** Chrome's statistics of a session, after `t` seconds. */
function chromeStats(t: number) {
  return [
    { type: 'codec', id: 'CV', mimeType: 'video/VP9', payloadType: 98, clockRate: 90000 },
    { type: 'codec', id: 'CA', mimeType: 'audio/opus', payloadType: 111, clockRate: 48000, channels: 2 },
    {
      type: 'inbound-rtp',
      id: 'V',
      kind: 'video',
      codecId: 'CV',
      bytesReceived: 500_000 * t,
      packetsReceived: 400 * t,
      packetsLost: 4 * t,
      jitter: 0.004,
      jitterBufferDelay: 2 * t,
      jitterBufferEmittedCount: 50 * t, // 40 ms
      framesDecoded: 60 * t,
      framesDropped: t,
      totalDecodeTime: 0.18 * t, // 3 ms per frame
      keyFramesDecoded: 2,
      frameWidth: 1920,
      frameHeight: 1080,
      framesPerSecond: 60,
      decoderImplementation: 'ExternalDecoder (VaapiVideoDecoder)',
      powerEfficientDecoder: true,
      nackCount: 3,
      pliCount: 1,
      firCount: 0,
      freezeCount: 1,
      totalFreezesDuration: 0.5,
    },
    {
      type: 'inbound-rtp',
      id: 'A',
      kind: 'audio',
      codecId: 'CA',
      bytesReceived: 16_000 * t,
      packetsReceived: 50 * t,
      packetsLost: 0,
      totalSamplesReceived: 48_000 * t,
      concealedSamples: 480 * t,
    },
    { type: 'transport', id: 'T', selectedCandidatePairId: 'P' },
    { type: 'candidate-pair', id: 'P', localCandidateId: 'L', currentRoundTripTime: 0.03 },
    { type: 'local-candidate', id: 'L', protocol: 'udp', candidateType: 'srflx' },
  ];
}

test('reads the video, audio and connection of a session', () => {
  const s = readSample(chromeStats(10), 10_000);
  expect(s.video).toMatchObject({
    codec: 'VP9 (98)',
    width: 1920,
    height: 1080,
    fps: 60,
    decoded: 600,
    dropped: 10,
    decoder: 'ExternalDecoder (VaapiVideoDecoder)',
    hardware: true,
    plis: 1,
  });
  expect(s.video?.bufferMs).toBeCloseTo(40);
  expect(s.video?.decodeMs).toBeCloseTo(3);
  expect(s.video?.jitterMs).toBeCloseTo(4);
  expect(s.audio).toMatchObject({ codec: 'opus (111)', format: '48 kHz, 2 ch' });
  expect(s.audio?.concealed).toBeCloseTo(0.01);
  expect(s.rttMs).toBeCloseTo(30);
  expect(s.route).toBe('UDP, srflx');
  expect(delayFromServerMs(s)).toBeCloseTo(15 + 40 + 3);
});

test('rates come from two readings of the same session', () => {
  const a = readSample(chromeStats(10), 10_000);
  const b = readSample(chromeStats(12), 12_000);
  expect(ratesOf(undefined, a)).toEqual({});
  const r = ratesOf(a, b);
  expect(r.videoBps).toBeCloseTo(4_000_000);
  expect(r.audioBps).toBeCloseTo(128_000);
  expect(r.loss).toBeCloseTo(8 / (900 + 8));
});

test('without transport statistics (Firefox), the selected pair is used', () => {
  const s = readSample(
    [
      { type: 'candidate-pair', id: 'P1', state: 'failed', currentRoundTripTime: 1 },
      { type: 'candidate-pair', id: 'P2', selected: true, localCandidateId: 'L', currentRoundTripTime: 0.05 },
      { type: 'local-candidate', id: 'L', protocol: 'tcp', candidateType: 'host' },
    ],
    0,
  );
  expect(s.rttMs).toBeCloseTo(50);
  expect(s.route).toBe('TCP, host');
  expect(s.video).toBeUndefined();
  expect(delayFromServerMs(s)).toBeUndefined();
});

test('formats byte counts', () => {
  expect(formatBytes(12_345)).toBe('12 kB');
  expect(formatBytes(12_345_678)).toBe('12.3 MB');
  expect(formatBytes(2_500_000_000)).toBe('2.50 GB');
});
