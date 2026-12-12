# game-toolkit-gfx

[![Crates.io](https://img.shields.io/crates/v/game-toolkit-gfx.svg)](https://crates.io/crates/game-toolkit-gfx)
[![docs.rs](https://img.shields.io/docsrs/game-toolkit-gfx)](https://docs.rs/game-toolkit-gfx)
[![license](https://img.shields.io/badge/license-EUPL--1.2%20OR%20MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/sunsided/game-toolkit#license)
[![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)](https://github.com/rust-secure-code/safety-dance/)

The rendering layer of [**game-toolkit**](https://github.com/sunsided/game-toolkit), built on
wgpu: sprite / primitive (SDF circle, line) / text batchers, an atlas tilemap, a `Painter`
API with layered 2D draw order, optional depth buffer + MSAA, an instanced 3D mesh pipeline,
and an optional [vello](https://github.com/linebender/vello) vector backend (`vector` feature).

| | | |
|---|---|---|
| [![SDF shapes, gradients and lines](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/03_primitives.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/03_primitives) | [![A lit HDR 3D scene with shadows and bloom](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/20_lit_scene.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/20_lit_scene) | [![The CRT post-processing filter](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/18_post.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/18_post) |

Part of game-toolkit, a Rust workspace of small crates for 2D and 3D game jams. Most users
depend on [`game-toolkit`](https://crates.io/crates/game-toolkit) rather than this crate
directly. See the [workspace README](https://github.com/sunsided/game-toolkit#readme) for the
full toolkit, examples, and quick-start.

## Documentation

API docs: <https://docs.rs/game-toolkit-gfx>
