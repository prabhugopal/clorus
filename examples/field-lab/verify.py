"""Optional independent check: reproduce the saved metrics from the exported weights."""
import json
import math
from pathlib import Path

html = Path("clorus-field.html").read_text(encoding="utf-8")
runs = json.loads(html.split("const runs=", 1)[1].split(";", 1)[0])
assert len(runs) == 3

def infer(x, y, w):
    if len(w) == 3:
        z = w[0] + x*w[1] + y*w[2]
    else:
        z = w[0] + sum(w[i+3] * math.tanh(x*w[i] + y*w[i+1] + w[i+2])
                       for i in range(1, len(w), 4))
    return 1.0 / (1 + math.exp(-z))

for name, (training, test, line, net) in zip(("Rings", "Moons", "XOR"), runs):
    assert len(training) == 96 and len(test) == 48
    assert not {tuple(p[:2]) for p in training} & {tuple(p[:2]) for p in test}
    for width, track in [(3, line), (33, net)]:
        assert len(track) == 61 and track[-1][0] < track[0][0]
        for step, (loss, correct, w) in enumerate(track):
            assert len(w) == width and all(map(math.isfinite, w))
            hits = sum((infer(x, y, w) >= .5) == bool(label) for x, y, label in test)
            errors = [abs(label-infer(x, y, w)) for x, y, label in training]
            bce = -sum(math.log(max(1e-15, 1-e)) for e in errors) / len(training)
            assert hits == correct, (name, width, step, hits, correct)
            assert abs(bce-loss) < 1e-10, (name, width, step, bce, loss)
        print(name, width, "weights:", track[-1][1], "/ 48")
print("PASS: all 366 snapshots match the model, loss and held-out score.")
