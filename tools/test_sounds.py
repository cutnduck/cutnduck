"""Makes test sounds for trying the app on something like real material, with nothing but
Python's standard library (no numpy).

    python3 tools/test_sounds.py [OUTPUT_FOLDER]      (default: test-sounds/)

Writes `news-bed.wav` (24-bit, 48 kHz, stereo): a music bed in the style of a news
programme, 124 BPM in D minor. A strong hit opens it, then a clock-like ticking drives it,
growing in four 8-bar sections (pads and bass, then a kick, then a plucked arpeggio, then
everything), and a rising swell leads into a closing hit.

Every distinct sound is made once and copied into place; reverb is linear, so each sound
gets its own reverb tail once instead of running the reverb over the whole minute.
"""

import math
import random
import struct
import sys
from array import array
from pathlib import Path

SR = 48000
BPM = 124
BEAT = 60 / BPM
STEP = BEAT / 4  # a 16th note
BAR = BEAT * 4
TAU = 2 * math.pi

rnd = random.Random(90)  # the same file every time


def zeros(n):
    return array("d", bytes(8 * n))


def secs(n):
    return int(round(n * SR))


# ---------- building blocks ----------

def lowpass(x, cutoff):
    """One-pole low-pass; `cutoff` is a number (Hz) or a function of the sample index."""
    y, out = 0.0, zeros(len(x))
    if callable(cutoff):
        for i, v in enumerate(x):
            a = 1 - math.exp(-TAU * cutoff(i) / SR)
            y += a * (v - y)
            out[i] = y
    else:
        a = 1 - math.exp(-TAU * cutoff / SR)
        for i, v in enumerate(x):
            y += a * (v - y)
            out[i] = y
    return out


def highpass(x, cutoff):
    lo = lowpass(x, cutoff)
    return array("d", (v - l for v, l in zip(x, lo)))


def saw(f, n, phase=0.0):
    """Sawtooth with a little smoothing at the jump (fewer harsh overtones)."""
    out, p, inc = zeros(n), phase, f / SR
    for i in range(n):
        p += inc
        if p >= 1:
            p -= 1
        # polyBLEP
        v = 2 * p - 1
        if p < inc:
            t = p / inc
            v -= t + t - t * t - 1
        elif p > 1 - inc:
            t = (p - 1) / inc
            v -= t * t + t + t + 1
        out[i] = v
    return out


def cents(f, c):
    return f * 2 ** (c / 1200)


def mix_into(dst, src, at, gain=1.0):
    """Adds `src` into `dst` starting at sample `at` (cut at the end of `dst`)."""
    end = min(len(dst), at + len(src))
    for i in range(max(0, at), end):
        dst[i] += src[i - at] * gain


def reverb(x, tail=2.2, wet=1.0):
    """A small hall (Schroeder: four damped combs, then two all-passes per side). Returns the
    reverb alone, (left, right), `tail` seconds longer than `x`."""
    n = len(x) + secs(tail)
    src = zeros(n)
    src[: len(x)] = x
    combs = zeros(n)
    for ms, g in ((29.7, 0.84), (37.1, 0.83), (41.1, 0.82), (43.7, 0.81)):
        d = secs(ms / 1000)
        buf, damp, j = [0.0] * d, 0.0, 0
        for i in range(n):
            out = buf[j]
            damp += 0.35 * (out - damp)
            buf[j] = src[i] + damp * g
            combs[i] += out
            j = j + 1 if j + 1 < d else 0
    sides = []
    for delays in ((5.0, 1.7), (5.9, 2.3)):
        y = combs
        for ms in delays:
            d, g = secs(ms / 1000), 0.7
            buf, j, out = [0.0] * d, 0, zeros(n)
            for i in range(n):
                b = buf[j]
                v = y[i] + g * b
                buf[j] = v
                out[i] = b - g * v
                j = j + 1 if j + 1 < d else 0
            y = out
        sides.append(array("d", (v * 0.25 * wet for v in y)))
    return sides[0], sides[1]


# ---------- the sounds ----------

def hit():
    """The opening (and closing) hit: a D minor chord stab, a deep boom and a noise impact."""
    n = secs(3.0)
    chord = [73.42, 110.0, 146.83, 174.61, 220.0, 293.66, 349.23]
    sides = []
    for detune in (-5, 5):
        s = zeros(n)
        for f in chord:
            mix_into(s, saw(cents(f, detune), n, rnd.random()), 0, 0.12)
        s = lowpass(s, lambda i: 300 + 5500 * math.exp(-i / secs(0.35)))
        for i in range(n):
            t = i / SR
            s[i] *= min(1.0, t / 0.004) * math.exp(-t / 0.55)
        sides.append(s)
    boom = zeros(n)
    p = 0.0
    for i in range(n):
        t = i / SR
        p += TAU * (36 + 70 * math.exp(-t / 0.12)) / SR
        boom[i] = math.sin(p) * math.exp(-t / 0.7) * min(1.0, t / 0.002)
    noise = array("d", (rnd.uniform(-1, 1) for _ in range(secs(0.4))))
    noise = lowpass(highpass(noise, 250), 3500)
    for i in range(len(noise)):
        noise[i] *= math.exp(-i / SR / 0.07)
    mono = zeros(n)
    mix_into(mono, boom, 0, 0.9)
    mix_into(mono, noise, 0, 0.8)
    return [array("d", (a + b for a, b in zip(s, mono))) for s in sides]


def tick(tone):
    """A clock tick: a short metallic blip and a click. `tone`: 0 high tick, 1 lower tock."""
    n = secs(0.07)
    f1, f2 = (2600.0, 5900.0) if tone == 0 else (1650.0, 4100.0)
    click = highpass(array("d", (rnd.uniform(-1, 1) for _ in range(n))), 3000)
    out = zeros(n)
    for i in range(n):
        t = i / SR
        out[i] = (0.7 * math.sin(TAU * f1 * t) + 0.3 * math.sin(TAU * f2 * t)) * math.exp(-t / 0.007) \
            + 0.5 * click[i] * math.exp(-t / 0.0015)
    return out


def kick():
    n = secs(0.45)
    out, p = zeros(n), 0.0
    for i in range(n):
        t = i / SR
        p += TAU * (46 + 110 * math.exp(-t / 0.035)) / SR
        out[i] = math.sin(p) * math.exp(-t / 0.22) * min(1.0, t / 0.001)
    return out


def bass(f, length):
    """A plucked, filtered saw for the pulsing 8ths."""
    n = secs(length)
    s = saw(f, n)
    s = lowpass(s, lambda i: 250 + 1100 * math.exp(-i / secs(0.06)))
    rel = secs(0.03)
    for i in range(n):
        t = i / SR
        env = min(1.0, t / 0.003) * (0.55 + 0.45 * math.exp(-t / 0.08))
        if i > n - rel:
            env *= (n - i) / rel
        s[i] *= env
    return s


def pad(chord, length):
    """Soft detuned saws for two bars of a chord, (left, right)."""
    n = secs(length)
    sides = []
    for side in (0, 1):
        s = zeros(n)
        for f in chord:
            for c in ((-8, 4) if side == 0 else (-3, 9)):
                mix_into(s, saw(cents(f, c), n, rnd.random()), 0, 0.06)
        s = lowpass(lowpass(s, 1400), 2200)
        for i in range(n):
            t = i / SR
            s[i] *= min(1.0, t / 0.5) * min(1.0, (length - t) / 0.4)
        sides.append(s)
    return sides


def pluck(f):
    n = secs(0.3)
    out = zeros(n)
    for i in range(n):
        t = i / SR
        out[i] = (math.sin(TAU * f * t) + 0.35 * math.sin(TAU * 2 * f * t) + 0.12 * math.sin(TAU * 3 * f * t)) \
            * math.exp(-t / 0.09) * min(1.0, t / 0.002)
    return out


def swell(length):
    """Noise that opens up and gets louder: leads into the closing hit."""
    n = secs(length)
    noise = array("d", (rnd.uniform(-1, 1) for _ in range(n)))
    s = lowpass(noise, lambda i: 200 + 7000 * (i / n) ** 2)
    for i in range(n):
        s[i] *= (i / n) ** 2.2
    return s


# ---------- the arrangement ----------

def build():
    chords = [  # two bars each: Dm, Bb, Gm, A
        (73.42, (146.83, 174.61, 220.0, 293.66)),
        (58.27, (116.54, 146.83, 174.61, 233.08)),
        (49.00, (98.0, 116.54, 146.83, 196.0)),
        (55.00, (110.0, 138.59, 164.81, 220.0)),
    ]
    first, bars = 1, 32  # bar 0 is the opening hit ringing out
    final = first + bars  # the closing hit
    length = final * BAR + 3.5
    n = secs(length)
    L, R = zeros(n), zeros(n)
    wetL, wetR = zeros(n), zeros(n)

    def put(sound, t, gain=1.0, pan=0.0, send=0.0, cache={}):
        """Places a sound (mono, or a (left, right) pair) at time t; `send` adds its reverb."""
        at = secs(t)
        if isinstance(sound, tuple):
            sl, sr_ = sound
        else:
            a = (pan + 1) * math.pi / 4  # equal-power pan
            sl, sr_ = sound, sound
            gain_l, gain_r = math.cos(a) * math.sqrt(2), math.sin(a) * math.sqrt(2)
            mix_into(L, sl, at, gain * gain_l)
            mix_into(R, sr_, at, gain * gain_r)
            sl = sr_ = None
        if sl is not None:
            mix_into(L, sl, at, gain)
            mix_into(R, sr_, at, gain)
        if send:
            key = id(sound)
            if key not in cache:
                dry = sound if not isinstance(sound, tuple) else array("d", ((a + b) / 2 for a, b in zip(*sound)))
                cache[key] = (sound, reverb(dry))  # keep the sound alive so its id stays unique
            rl, rr = cache[key][1]
            mix_into(wetL, rl, at, gain * send)
            mix_into(wetR, rr, at, gain * send)

    print("  sounds…", flush=True)
    the_hit = tuple(hit())
    ticks = [tick(0), tick(1)]
    the_kick = kick()
    basses = {f: bass(f, STEP * 2 * 0.9) for f, _ in chords}
    pads = [tuple(pad(ch, 2 * BAR)) for _, ch in chords]
    plucks = {f: pluck(f * 2) for _, ch in chords for f in ch}

    print("  arrangement…", flush=True)
    put(the_hit, 0, 2.0, send=0.6)
    for b in range(bars):
        bar = first + b
        t0 = bar * BAR
        section = b // 8  # 0..3: the ticking grows
        drive = (0.7, 0.8, 0.9, 1.0)[section]
        root, chord = chords[(b // 2) % 4]
        if b % 2 == 0:
            put(pads[(b // 2) % 4], t0, 0.55 + 0.15 * section)
        # bass: pulsing 8ths, the off-beats a little softer
        for e in range(8):
            put(basses[root], t0 + e * 2 * STEP, (0.55 if e % 2 else 0.7) * drive)
        # the ticking: tock on the beats, tick in between; at the end of each 4-bar phrase
        # the last beat rolls in 32nds
        for s in range(16):
            t = t0 + s * STEP
            on_beat = s % 4 == 0
            vel = (1.0 if on_beat else 0.55 if s % 2 else 0.75) * rnd.uniform(0.85, 1.0) * drive
            pan = 0.25 if s % 2 else -0.15
            put(ticks[1 if on_beat else 0], t, 0.5 * vel, pan, send=0.15)
            if b % 4 == 3 and s >= 12 and section >= 1:
                put(ticks[0], t + STEP / 2, 0.4 * vel * (s - 10) / 6, -pan, send=0.15)
        if section >= 1:  # kick: beats 1 and 3, then every beat
            for beat in range(4):
                if section == 3 or beat % 2 == 0:
                    put(the_kick, t0 + beat * BEAT, 0.8)
        if section >= 2:  # plucked arpeggio up and down the chord
            order = [0, 1, 2, 3, 2, 1, 2, 3]
            for s in range(16):
                f = chord[order[s % 8]]
                put(plucks[f], t0 + s * STEP, 0.16 * drive, -0.4 if s % 2 else 0.4, send=0.35)
    put(swell(2 * BAR), (final - 2) * BAR, 0.5)
    put(the_hit, final * BAR, 1.8, send=0.7)

    print("  reverb…", flush=True)
    for i in range(n):
        L[i] += wetL[i]
        R[i] += wetR[i]
    return L, R


def write_wav(path, L, R, peak_db=-1.0):
    """24-bit stereo WAV, scaled so the highest peak is `peak_db` dBFS."""
    peak = max(max(map(abs, L)), max(map(abs, R))) or 1.0
    g = 10 ** (peak_db / 20) / peak
    full = 2 ** 23 - 1
    data = bytearray()
    for l, r in zip(L, R):
        for v in (l, r):
            q = int(round(v * g * full))
            data += struct.pack("<i", q)[:3]
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVE")
        f.write(b"fmt " + struct.pack("<IHHIIHH", 16, 1, 2, SR, SR * 6, 6, 24))
        f.write(b"data" + struct.pack("<I", len(data)) + data)


def main():
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "test-sounds")
    out.mkdir(parents=True, exist_ok=True)
    print("news-bed.wav:", flush=True)
    L, R = build()
    write_wav(out / "news-bed.wav", L, R)
    print(f"  {len(L) / SR:.1f} s written to {out / 'news-bed.wav'}")


if __name__ == "__main__":
    main()
