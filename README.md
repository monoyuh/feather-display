<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/feather.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/feather-light.png">
    <img src="assets/feather.png" alt="Feather" width="170">
  </picture>
</p>

<h1 align="center">Feather</h1>

<p align="center"><em>A featherweight Linux display server, written from scratch in Rust.</em></p>

<p align="center">
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-2021-0f172a?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/crates-0-0d9488?style=flat-square" alt="Zero crates"></a>
  <a href="src/"><img src="https://img.shields.io/badge/tests-118%20passing-0d9488?style=flat-square" alt="118 tests passing"></a>
  <a href="src/kms_output.rs"><img src="https://img.shields.io/badge/KMS-verified-0f172a?style=flat-square" alt="KMS verified"></a>
</p>

<p align="center"><sub><code>0</code> dependencies · <code>1</code> compositor frame · <code>0</code> borrowed compositors</sub></p>

---

Feather asks one question: **how little does it take to own a display?**

No compositor framework. No graphics-stack crate tree. No mystery memory. Just Rust, raw Linux syscalls, a bounded damage compositor, and a direct line to DRM/KMS page flips. Small enough to read in an afternoon — disciplined enough to trust with every pixel on screen.

<table>
<tr>
<td align="center" width="33%">
<b>From scratch</b><br>
<sub>No libdrm, wlroots, smithay,<br>or hidden renderer.</sub>
</td>
<td align="center" width="33%">
<b>Featherweight</b><br>
<sub>Bounded pixel budgets, capped<br>objects, reused frame buffer.</sub>
</td>
<td align="center" width="33%">
<b>Real scanout</b><br>
<sub>Two XRGB8888 dumb buffers,<br>DRM page flips, real pixels.</sub>
</td>
</tr>
</table>

## Status

Feather is an early, deliberately small display server. Hardware KMS output has been verified at **1920×1080 on amdgpu**.

- [x] Native Feather protocol, damage compositor, floating WM
- [x] DRM/KMS page-flip output and clean CRTC restore
- [x] First real-hardware smoke test
- [ ] Wayland backend — `wl_shm`, `xdg-shell`, `wl_seat`, pointer and keyboard
- [ ] First real Wayland app on Feather

## Shape

```text
        Feather protocol  ·  Wayland (in progress)
                    │
                    ▼
   bounded compositor · floating WM · damage tracker
                    │
                    ▼
       DRM/KMS page flip  ·  fbdev  ·  headless
```

## Run

```sh
cargo build --release

# Headless: touches no display hardware
./target/release/feather --serve-headless 1280 720 "$XDG_RUNTIME_DIR/feather.sock"

# KMS: takes over the active display — run from a spare TTY
./target/release/feather --serve-kms /dev/dri/card1
```

> KMS takes DRM master and changes the live CRTC mode. Stop Feather with Ctrl+C or `SIGTERM` so the previous mode is restored.

## Elsewhere

[Architecture](ARCHITECTURE.md) · [Memory Budget](BUDGET.md) · [Unsafe Audit](UNSAFE_AUDIT.md) · [Decisions](DECISIONS.md) · [Backlog](BACKLOG.md)

<p align="center"><sub>Feather — light enough to fly.</sub></p>
