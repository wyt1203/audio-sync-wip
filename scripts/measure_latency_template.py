#!/usr/bin/env python3
"""Latency pulse/record-back template for AudioSync (software path, Bluetooth excluded).

Two modes:
  generate : make a mono 48 kHz 16-bit WAV with a 1 kHz 20 ms burst every 250 ms.
  analyze  : read a stereo 48 kHz 16-bit WAV where channel 0 is a reference
             (host output/pulse track) and channel 1 is the receiver output
             captured on the same recorder; detect burst onsets in both channels,
             pair them, and report latency p50/p95. Requires >= --min-samples.

The default 150 s at 250 ms gives ~596 pulses (>= 500 samples). For acceptance,
use an electrical loopback or acoustic same-frame capture, warm up, wired LAN,
and record both channels in the same WAV. Thresholds in this template are
deliberately simple; tune --ref-ratio / --cap-ratio or replace onset detection
with cross-correlation / hardware timestamping for production measurements.
"""
import argparse, array, json, math, statistics, sys, wave

def generate(args):
    rate = args.rate
    total = int(rate * args.duration)
    pcm = array.array('h', [0]) * total
    pulse_len = int(rate * args.pulse_ms / 1000.0)
    interval = args.interval_ms / 1000.0
    t = args.start_ms / 1000.0
    count = 0
    while t + args.pulse_ms / 1000.0 < args.duration:
        start = int(t * rate)
        for i in range(min(pulse_len, total - start)):
            ramp = min(1.0, i / (0.002 * rate), (pulse_len - i) / (0.002 * rate))
            pcm[start + i] = int(0.7 * 32767 * ramp * math.sin(2 * math.pi * 1000 * i / rate))
        count += 1
        t += interval
    w = wave.open(args.out, 'wb')
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate); w.writeframes(pcm.tobytes()); w.close()
    print('wrote %s: rate=%d duration=%.1fs pulses=%d interval_ms=%.1f pulse_ms=%.1f' % (args.out, rate, args.duration, count, args.interval_ms, args.pulse_ms))

def read_channels(path):
    w = wave.open(path, 'rb')
    if w.getsampwidth() != 2: raise SystemExit('only 16-bit PCM WAV is supported')
    ch = w.getnchannels(); rate = w.getframerate(); raw = w.readframes(w.getnframes()); w.close()
    samples = array.array('h'); samples.frombytes(raw)
    if sys.byteorder != 'little': samples.byteswap()
    if ch < 2: raise SystemExit('capture must have >= 2 channels (ref + captured)')
    left = samples[0::ch]; right = samples[1::ch]
    return rate, left, right

def onsets(samples, rate, ratio, refractory_ms=150.0):
    peak = max((abs(x) for x in samples), default=0)
    if peak == 0: return []
    threshold = peak * ratio
    out = []; last = -1
    refractory = int(rate * refractory_ms / 1000.0)
    for i, x in enumerate(samples):
        if abs(x) >= threshold and (last < 0 or i - last >= refractory):
            out.append(i); last = i
    return out

def percentile(sorted_values, p):
    if not sorted_values: return None
    k = max(1, int(math.ceil(p / 100.0 * len(sorted_values))))
    return sorted_values[min(len(sorted_values) - 1, k - 1)]

def analyze(args):
    rate, ch0, ch1 = read_channels(args.wav)
    if args.rate and rate != args.rate: print('warning: file rate %d != requested %d' % (rate, args.rate))
    ref = ch0 if args.ref_channel == 0 else ch1
    cap = ch1 if args.ref_channel == 0 else ch0
    if args.cap_channel is not None:
        cap = ch0 if args.cap_channel == 0 else ch1
    ref_on = onsets(ref, rate, args.ref_ratio)
    cap_on = onsets(cap, rate, args.cap_ratio)
    if not ref_on: raise SystemExit('no reference pulses detected; tune --ref-ratio')
    if not cap_on: raise SystemExit('no captured pulses detected; tune --cap-ratio')
    pre = int(rate * args.pre_ms / 1000.0)
    max_lat = int(rate * args.max_latency_ms / 1000.0)
    lat = []
    for r in ref_on:
        lo = max(0, r - pre); hi = min(len(cap) - 1, r + max_lat)
        found = next((c for c in cap_on if lo <= c <= hi), None)
        if found is not None:
            lat.append((found - r) * 1000.0 / rate)
    if not lat: raise SystemExit('no captured onset found near any reference pulse; check channels/offset')
    lat.sort()
    neg = sum(1 for x in lat if x < 0)
    result = {
        'file': args.wav, 'rate': rate, 'ref_onsets': len(ref_on), 'cap_onsets': len(cap_on),
        'samples': len(lat), 'required_samples': args.min_samples, 'negative_latencies': neg,
        'p50_ms': percentile(lat, 50), 'p95_ms': percentile(lat, 95),
        'min_ms': lat[0], 'max_ms': lat[-1], 'mean_ms': statistics.fmean(lat),
        'note': 'software/record-back latency; excludes Bluetooth; confirm measurement rig and thresholds'
    }
    print(json.dumps(result, indent=2, ensure_ascii=False))
    if args.json_out:
        with open(args.json_out, 'w', encoding='utf-8') as f: json.dump(result, f, indent=2, ensure_ascii=False)
    if len(lat) < args.min_samples:
        print('INCOMPLETE: only %d paired samples (< %d); record longer / reduce interval' % (len(lat), args.min_samples), file=sys.stderr)
        sys.exit(2)
    if neg > len(lat) // 2:
        print('WARNING: most latencies are negative; swap --ref-channel/--cap-channel or check wiring/offset', file=sys.stderr)

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest='cmd', required=True)
    g = sub.add_parser('generate'); g.add_argument('--out', default='pulse.wav'); g.add_argument('--rate', type=int, default=48000); g.add_argument('--duration', type=float, default=150.0); g.add_argument('--interval-ms', type=float, default=250.0); g.add_argument('--pulse-ms', type=float, default=20.0); g.add_argument('--start-ms', type=float, default=1000.0); g.set_defaults(func=generate)
    a = sub.add_parser('analyze'); a.add_argument('--wav', default='capture.wav'); a.add_argument('--rate', type=int, default=48000); a.add_argument('--ref-channel', type=int, choices=[0,1], default=0); a.add_argument('--cap-channel', type=int, choices=[0,1], default=None); a.add_argument('--ref-ratio', type=float, default=0.25); a.add_argument('--cap-ratio', type=float, default=0.25); a.add_argument('--pre-ms', type=float, default=50.0); a.add_argument('--max-latency-ms', type=float, default=300.0); a.add_argument('--min-samples', type=int, default=500); a.add_argument('--json-out', default=''); a.set_defaults(func=analyze)
    args = ap.parse_args(); args.func(args)

if __name__ == '__main__': main()