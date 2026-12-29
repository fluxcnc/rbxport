"""Score where the "1" falls in each track's stored beat grid.

stdin: {"tracks":[{"id","path","beats":[[number, time_ms],...]}]}; stdout: one JSON object per line.
Two independent signals are scored for each of the 4 beats of the stored bar:
 - neural: Beat This! downbeat probability at the grid beats;
 - structure: how strongly the sound changes at each beat (changes land on a bar line).
"""
import json
import os
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

os.environ.setdefault("TORCH_HOME", str(Path(__file__).resolve().parent / ".downbeat" / "models"))
import numpy as np
import soundfile as sf
import torch
from beat_this.inference import Audio2Frames

FPS = 50
EDGES = [40, 65, 100, 160, 250, 400, 630, 1000, 1600, 2500, 4000, 6300, 10000]


def near(curve, seconds):
    """Highest value within one frame of each time."""
    at = np.round(np.asarray(seconds) * FPS).astype(int)
    padded = np.pad(curve, 1)
    return np.max([padded[np.clip(at + k, 0, len(padded) - 1)] for k in (0, 1, 2)], axis=0)


def structure(mono, rate, seconds):
    """Size of the change in sound at each beat, keeping local peaks only."""
    size, hop = 2048, 512
    frames = np.lib.stride_tricks.sliding_window_view(mono, size)[::hop]
    window, bins = np.hanning(size).astype("float32"), np.fft.rfftfreq(size, 1 / rate)
    bands = [(bins >= a) & (bins < b) for a, b in zip(EDGES, EDGES[1:])]
    levels = []
    for start in range(0, len(frames), 4096):
        power = np.abs(np.fft.rfft(frames[start:start + 4096] * window, axis=1)) ** 2
        levels.append(np.stack([power[:, b].mean(1) for b in bands], 1))
    levels = np.log10(np.concatenate(levels) + 1e-6)
    total = np.concatenate([np.zeros((1, levels.shape[1])), np.cumsum(levels, 0)])
    # A frame belongs to a beat by its centre.
    edge = np.clip(np.ceil((np.asarray(seconds) * rate - size / 2) / hop).astype(int), 0, len(levels))
    novelty = np.zeros(len(edge))
    for beats in (4, 8, 16, 32):
        change = np.zeros(len(edge))
        for i in range(beats, len(edge) - beats):
            a, b, c = edge[i - beats], edge[i], edge[i + beats]
            if a < b < c:
                change[i] = np.linalg.norm((total[b] - total[a]) / (b - a) - (total[c] - total[b]) / (c - b))
        peak = np.r_[False, (change[1:-1] > change[:-2]) & (change[1:-1] >= change[2:]), False]
        novelty += np.where(peak & (change > .25), change, 0)
    return novelty


def by_position(values, position):
    """Average evidence on each of the 4 stored beat numbers."""
    return np.array([values[position == p].mean() if (position == p).any() else 0 for p in range(4)])


def judge(down, change, change_at_one, on, off, half, parts):
    """ok, probably_ok (thin evidence), off (both signals agree), unsure (listen), or no_clear_beat."""
    at, strength = int(down.argmax()), float(down.max())
    neural, sound = down / max(down.sum(), 1e-9), change / max(change.sum(), 1e-9)
    fine = "ok" if neural[0] >= .4 and sound[0] >= .25 or sound[0] >= .4 else "probably_ok"
    move = at + (.5 if half else 0)
    if max(on, off) < .25 or strength < .15:
        return "no_clear_beat", None
    if move == 0:
        return (fine if neural[0] >= .4 or change.argmax() == 0 else "unsure"), None
    # Loops make beat 3 look like beat 1, so one signal alone never counts as off.
    clear = neural[at] >= .6 and strength >= .4 and parts == {at} and (half or neural[at] >= 3 * neural[0])
    if clear and change[at] >= change_at_one:
        return "off", move
    if not clear and not half and change.argmax() == 0:
        return fine, None
    return "unsure", move


def score(track, model, gpu):
    audio, rate = sf.read(track["path"], dtype="float32", always_2d=True)
    mono = audio.mean(1)
    beats = np.array(track["beats"], dtype=float)
    position, seconds = beats[:, 0].astype(int) - 1, beats[:, 1] / 1000
    with gpu, torch.inference_mode():
        beat, down = (torch.sigmoid(x).cpu().numpy() for x in model(mono, rate))
    middles = seconds + np.median(np.diff(seconds)) / 2
    on, off = float(near(beat, seconds).mean()), float(near(beat, middles).mean())
    half = off >= .4 and off >= 3 * on  # the grid sits between the beats
    times = middles if half else seconds
    down_at = near(down, times)
    change = by_position(structure(mono, rate, times), position)
    change_at_one = by_position(structure(mono, rate, seconds), position)[0] if half else change[0]
    # The bar position has to hold through the track, not just win on average.
    parts = {int(by_position(down_at[i], position[i]).argmax()) for i in np.array_split(np.arange(len(times)), 3)}
    mean = by_position(down_at, position)
    verdict, move = judge(mean, change, change_at_one, on, off, half, parts)
    percent = lambda v: (100 * v / max(v.sum(), 1e-9)).astype(float).round().astype(int).tolist()
    return {"id": track["id"], "verdict": verdict, "move_beats": move,
            "tracker_percent_by_beat": percent(mean), "sound_change_percent_by_beat": percent(change)}


def main():
    torch.set_num_threads(int(os.environ.get("DOWNBEAT_THREADS", "4")))
    model = Audio2Frames("final0", "cuda" if torch.cuda.is_available() else "cpu")
    gpu = threading.Lock()

    def run(track):
        try:
            if len(track["beats"]) < 64:
                raise ValueError("Beat grid is too short to judge")
            return score(track, model, gpu)
        except Exception as e:
            return {"id": track["id"], "error": f"{type(e).__name__}: {e}"}

    # Decoding and the sound-change signal run side by side; the model takes one track at a time.
    with ThreadPoolExecutor(4) as pool:
        for result in pool.map(run, json.load(sys.stdin)["tracks"]):
            print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
