# Clorus Field Lab — decision boundaries

Can a straight line put one class of points inside another? Train a logistic
regression model and a small multilayer perceptron (MLP) on the same data,
then watch where each puts its decision boundary.

## Try it in a minute

Open **clorus-field.html** in a modern browser with JavaScript enabled.
No network, external assets, package installs or server are needed. If a
file preview shows only the title or an empty map, download the file and
open it in a browser on a computer. Some mobile file viewers disable scripts.
The HTML file is a replay of Clorus-trained models, not a WebAssembly build.

1. Start with **Rings** at epoch 240. Toggle **Linear** and **Neural net**.
   Look at the white line where the predicted probabilities are equal.
2. In **Neural net**, click **Replay training**. Pause midway. Switch the
   model without changing the epoch. Scrub the slider in either direction.
3. Tap the map to see the probability of class A (lime circle) and class B
   (lilac diamond). The background shows the predicted class. Show test
   points to see held-out examples as outlined markers; orange halos are mistakes.
4. Try **Moons**: the final training losses differ, yet both classifiers get
   42 right. Then try **XOR** where opposite quadrants have the same label.

## Run with Clorus

From this directory with Clorus on PATH. Tested on macOS and Linux
(x86-64), which train the same weights to the last bit. No Cargo
dependencies, external datasets, Python, GPU or GPUI window server are
needed.

    clorus run -- --live

Open **http://127.0.0.1:8787/** on the same machine. Wait for "Clorus live".
Choose **Add B**, click near the middle of the green cluster on Rings a few
times, and select **Retrain**. Look at how much the boundary changes. Undo
removes the last edit and returns to the final epoch. Switching datasets or
using Reset restores the original data. Changes live only in this tab.
Revisiting a recent identical run reuses its trajectory.

The live server uses clorus.http, which listens on this machine's
loopback address alone (127.0.0.1) unless told otherwise, so only programs
on the same machine reach it. The demo also checks the Host and Origin
headers and a custom request header, against pages of other sites calling
it through your browser. None of this is authentication: do not expose or
forward the port. Stop with Ctrl+C. Use the static file for sharing.

Other commands (from the project root):

    clorus run -- --check    # train six models, check results, don't write files
    clorus run               # train and overwrite clorus-field.html
    python3 verify.py        # optional: re-evaluate all saved weights independently

## Read the model

- **src/main.clrs** generates the data and trains on CPU. Read predict,
  gradient!, update-weights! and train in order. All weights, activations,
  data and gradient storage are primitive double arrays. The update and zeroing
  pass uses ^:simd over distinct private arrays; the gradient accumulation is
  intentionally sequential. This is not a claim of measured SIMD speedup.
- **view.html** is a template for both modes. JavaScript does forward inference
  to paint the map, render charts and handle inputs. It never updates weights.
  The live page posts points to Clorus. Offline mode embeds six complete
  histories in one file; both modes show saved steps, not elapsed compute time.
- **verify.py** is an optional standard-library check. It reads the embedded
  data and weights and compares loss and test accuracy at every saved epoch.
  It is not used in training or for the GUI.

## How it learns

For inputs (x,y), the linear model uses the sigmoid of b + wx*x + wy*y.
The MLP replaces the straight line's logit with an output bias plus a sum
of eight learned, weighted tanh activations. There are 3 or 33 trainable
scalars respectively. The predicted probability is for class B (label 1).
The decision threshold is 0.5. Probabilities are not calibrated.

We minimize mean binary cross-entropy using full-batch gradient descent
(learning rate 0.8, fixed initialization, 240 steps). An epoch is one pass
over all training points followed by one update. Epoch 0 is the initial
model. Each saved frame holds [training loss, number of correct test
predictions, weights]. Saving every four epochs yields 61 frames per model.

Each example uses deterministic synthetic data. There are 96 training points
and 48 separate test points from a shifted sampling of the same generator.
The test points never enter the gradient. Model comparison on these tiny
datasets is educational, not an estimate of real-world performance.

| Final test correct | Linear | Neural net |
|---|---:|---:|
| Rings | 24/48 | 48/48 |
| Moons | 42/48 | 42/48 |
| XOR | 24/48 | 48/48 |

To experiment with learning rate, change the 0.8 in train, regenerate the
page and compare the curves. If you change the model shape, also adjust
the weight layout in view.html. No Candle, GPUI, GPU or Rust FFI is needed for
this small model.
