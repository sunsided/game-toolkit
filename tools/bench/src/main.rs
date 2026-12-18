//! Renders fixed scenes with the toolkit and reports, per scene, the CPU time of a frame's
//! draw calls and the GPU time of each render pass (`Graphics::set_pass_timing`).
//!
//! ```sh
//! task bench                                  # every suite, one process each
//! task bench -- --save target/bench.tsv       # keep the numbers of a known-good build
//! task bench -- --compare target/bench.tsv    # fails when a scene got slower twice in a row
//! task bench -- --suite 3d-hdr --frames 600
//! ```
//!
//! The numbers belong to one machine, picture size and GPU load: compare runs of the same
//! setup only, with nothing else on the GPU.
//!
//! The frames are drawn without a window (`Graphics::headless`), one after the other as fast
//! as the GPU takes them, so no display is needed and none paces them. That matters for the
//! numbers: a GPU that waits for a display between frames is busy a quarter of the time and
//! clocks down (a laptop's to a third), by an amount that changes from scene to scene and
//! run to run, and every pass reads longer by as much. `--window` draws into a window
//! instead, with the display's pacing and `2d/egui`, which needs one; `xvfb-run -a` gives a
//! display, with `env -u WAYLAND_DISPLAY` before it in a Wayland session, where the window
//! would else open on the desktop (and stand still while the screen is locked).
//!
//! What decides a comparison is a scene's `gpu.passes` (15 % by default) and `cpu.render`
//! (40 %: it varies that much between runs of one build on a laptop). The time of a single pass
//! is less sure than their sum: the GPU works on passes side by side, so one may show some of
//! its neighbour's time.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use clap::Parser;
use game_toolkit::prelude::*;

mod scenes;

use scenes::{Scene, World};

/// Frames of a scene that are drawn before it is measured.
const WARMUP: u32 = 30;
/// Slowdowns smaller than this many milliseconds never count as slower.
const NOISE_MS: f32 = 0.05;

#[derive(Parser, Clone)]
#[command(about = "Renders fixed scenes and reports CPU and per-pass GPU times.")]
struct Args {
    /// The suite to run: 2d, pixel, 3d or 3d-hdr. Without it, all of them, one process each.
    #[arg(long)]
    suite: Option<String>,
    /// Frames measured per scene, after the warm-up.
    #[arg(long, default_value_t = 240, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    frames: u32,
    /// Write the results to this file, for a later `--compare`: another file than that one.
    /// A run that saves is not measured a second time.
    #[arg(long)]
    save: Option<PathBuf>,
    /// Compare with the results in this file and fail when a scene got slower.
    #[arg(long)]
    compare: Option<PathBuf>,
    /// How many percent slower than `--compare` the GPU time of a scene's passes may be.
    #[arg(long, default_value_t = 15.0)]
    tolerance: f32,
    /// The same for the CPU time, which varies more from run to run: with how busy the
    /// machine is and which core the process lands on.
    #[arg(long, default_value_t = 40.0)]
    cpu_tolerance: f32,
    /// Draw the HDR scene at this fraction of the window's size (`Graphics::set_scene_scale`).
    #[arg(long, default_value_t = 1.0)]
    scene_scale: f32,
    /// Draw into a window, at the pace of its display, and measure `2d/egui` too.
    #[arg(long)]
    window: bool,
}

/// Scenes that share one `AppConfig`, run in one process.
struct Suite {
    name: &'static str,
    scenes: &'static [Scene],
    configure: fn(&mut AppConfig),
}

/// A depth buffer and 4x MSAA, as a 3D game has them.
fn three_d(config: &mut AppConfig) {
    config.depth_format = Some(wgpu::TextureFormat::Depth32Float);
    config.msaa_samples = 4;
}

const SCENES_3D: &[Scene] = &[
    Scene::Cubes,
    Scene::Sorted,
    Scene::Terrain,
    Scene::Lights,
    Scene::Glass,
    Scene::Inside,
    Scene::Retained,
];

const SUITES: &[Suite] = &[
    Suite {
        name: "2d",
        scenes: &[
            Scene::Sprites,
            Scene::Shapes,
            Scene::Text,
            Scene::Tilemap,
            Scene::Egui,
        ],
        configure: |_| {},
    },
    Suite {
        name: "pixel",
        scenes: &[Scene::Pixel],
        configure: |config| config.virtual_resolution = Some((320, 180)),
    },
    Suite {
        name: "3d",
        scenes: SCENES_3D,
        configure: three_d,
    },
    Suite {
        name: "3d-hdr",
        scenes: &[
            Scene::Cubes,
            Scene::Sorted,
            Scene::Terrain,
            Scene::Lights,
            Scene::Glass,
            Scene::Graded,
        ],
        configure: |config| {
            three_d(config);
            config.hdr = true;
        },
    },
];

/// The command line, for `Game::init`, which takes no arguments.
static ARGS: OnceLock<Args> = OnceLock::new();
/// Set when a scene is slower than its `--compare` entry allows.
static SLOWER: AtomicBool = AtomicBool::new(false);

/// What one measured frame took.
#[derive(Default)]
struct Samples {
    /// Milliseconds of the draw calls and their flush, one entry per frame.
    cpu: Vec<f32>,
    /// The passes of the frames the GPU timed.
    gpu: Vec<Vec<PassTiming>>,
}

struct Bench {
    args: &'static Args,
    suite: &'static Suite,
    /// The scenes of the suite that can be drawn: all, with a window.
    scenes: Vec<Scene>,
    world: World,
    /// Index of the scene being measured.
    scene: usize,
    /// Frames drawn of that scene, the warm-up included.
    frame: u32,
    samples: Samples,
    /// The `--compare` file: milliseconds by scene and row.
    baseline: HashMap<(String, String), f32>,
}

/// The bench in a window: the app loop draws its frames.
struct Windowed(Bench);

impl Game for Windowed {
    fn init(ctx: &mut Context) -> Result<Self> {
        let ui = Ui::new(&ctx.gfx)?;
        Ok(Self(Bench::new(&mut ctx.gfx, &mut ctx.rng, Some(ui))?))
    }

    fn update(&mut self, _ctx: &mut Context, _dt: f32) {}

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        if self.0.frame(&mut ctx.gfx, frame) {
            ctx.quit();
        }
    }

    fn raw_window_event(&mut self, _ctx: &mut Context, event: &winit::event::WindowEvent) -> bool {
        let ui = self.0.world.ui.as_mut();
        ui.is_some_and(|ui| ui.on_window_event(event))
    }
}

impl Bench {
    /// Set the suite of the command line up on `gfx`; `ui` is there with a window.
    fn new(gfx: &mut Graphics, rng: &mut Rng, ui: Option<Ui>) -> Result<Self> {
        let args = ARGS.get().expect("set in main");
        let suite = args.suite.as_deref().and_then(find_suite);
        let suite = suite.expect("checked in main");
        let timed = gfx.set_pass_timing(true);
        let has_window = ui.is_some();
        let world = World::new(gfx, rng, suite.name, ui)?;
        gfx.set_scene_scale(args.scene_scale);
        let (scene_width, scene_height) = gfx.scene_size();

        let (width, height) = gfx.window_size();
        let info = gfx.adapter_info();
        // What the numbers depend on besides the code.
        let setup = format!(
            "# {}: {} ({:?}), {width}x{height}, {} samples, hdr {}{}{}{}",
            suite.name,
            info.name,
            info.backend,
            gfx.multisample().count,
            gfx.hdr_active(),
            if has_window { ", in a window" } else { "" },
            if (scene_width, scene_height) == (width, height) {
                String::new()
            } else {
                format!(", scene {scene_width}x{scene_height}")
            },
            if timed { "" } else { ", no GPU timestamps" },
        );
        let header = format!("{setup}, {} frames", args.frames);
        println!("{header}");
        if let Some(path) = &args.save {
            append(path, &header)?;
        }
        let baseline = match &args.compare {
            Some(path) => std::fs::read_to_string(path)?,
            None => String::new(),
        };
        let prefix = format!("# {}:", suite.name);
        let saved = baseline.lines().find(|line| line.starts_with(&prefix));
        if let Some(saved) = saved.filter(|saved| !saved.starts_with(&setup)) {
            println!("# warning: the saved run had another setup:\n{saved}");
        }
        let baseline = parse(&baseline);

        let scenes = suite.scenes.iter().copied();
        let scenes: Vec<_> = scenes.filter(|s| has_window || *s != Scene::Egui).collect();
        let mut bench = Self {
            args,
            suite,
            scenes,
            world,
            scene: 0,
            frame: 0,
            samples: Samples::default(),
            baseline,
        };
        if let Some(first) = bench.scenes.first() {
            bench.world.enter(gfx, *first);
        }
        Ok(bench)
    }

    /// Draw a frame of the scene being measured into `frame`. Returns whether that was the
    /// last frame of the last scene.
    fn frame(&mut self, gfx: &mut Graphics, frame: &mut Frame) -> bool {
        let Some(&scene) = self.scenes.get(self.scene) else {
            return true;
        };
        let start = Instant::now();
        self.world.draw(scene, gfx, frame);
        gfx.flush_pending(frame);
        let cpu = start.elapsed().as_secs_f32() * 1e3;

        self.frame += 1;
        let gpu = gfx.take_pass_timings();
        if self.frame <= WARMUP {
            return false;
        }
        self.samples.cpu.push(cpu);
        self.samples.gpu.extend(gpu);
        if self.frame < WARMUP + self.args.frames {
            return false;
        }

        if let Err(e) = self.report() {
            eprintln!("could not write the results: {e}");
            SLOWER.store(true, Ordering::Relaxed);
        }
        self.scene += 1;
        self.frame = 0;
        self.samples = Samples::default();
        match self.scenes.get(self.scene) {
            Some(scene) => self.world.enter(gfx, *scene),
            None => return true,
        }
        false
    }

    /// Print the finished scene's rows, save them and compare them with the baseline.
    fn report(&self) -> Result<()> {
        let scene = self.scenes[self.scene];
        let key = format!("{}/{}", self.suite.name, scene.name());
        println!("{key}  ({} GPU readings)", self.samples.gpu.len());
        for (label, ms) in rows(&self.samples) {
            let was = self.baseline.get(&(key.clone(), label.clone())).copied();
            // Single passes trade time with their neighbours, and the span has the gaps that
            // other programs on the GPU leave: only the two sums decide.
            let decides = label == "cpu.render" || label == "gpu.passes";
            let cpu = label == "cpu.render";
            let percent = if cpu {
                self.args.cpu_tolerance
            } else {
                self.args.tolerance
            };
            let limit = was.map(|w| (w * (1.0 + percent / 100.0)).max(w + NOISE_MS));
            let slower = decides && limit.is_some_and(|l| ms > l);
            let change = was.map_or(String::new(), |w| {
                let percent = if w > 0.0 { (ms / w - 1.0) * 100.0 } else { 0.0 };
                format!("   was {w:7.3} ({percent:+.1} %)")
            });
            let mark = if slower { "   SLOWER" } else { "" };
            println!("  {label:<26}{ms:8.3} ms{change}{mark}");
            if slower {
                SLOWER.store(true, Ordering::Relaxed);
            }
            if let Some(path) = &self.args.save {
                append(path, &format!("{key}\t{label}\t{ms}"))?;
            }
        }
        Ok(())
    }
}

/// Draw the suite's frames without a window, each as soon as the GPU is done with the one
/// before: nothing else holds the loop back, and the frames must not pile up.
fn run_headless(config: &AppConfig) -> Result<()> {
    let graphics = config.graphics_config();
    let graphics = Graphics::headless(config.width, config.height, &graphics);
    let mut gfx = pollster::block_on(graphics)?;
    let mut bench = Bench::new(&mut gfx, &mut Rng::new(Rng::DEFAULT_SEED), None)?;
    loop {
        let mut frame = gfx.begin_frame()?;
        let done = bench.frame(&mut gfx, &mut frame);
        gfx.present(frame);
        gfx.device().poll(wgpu::PollType::wait_indefinitely())?;
        if done {
            return Ok(());
        }
    }
}

/// The rows of a scene: the CPU time, the GPU's sum and span, then every pass by label,
/// indented. The GPU rows are the median over the measured frames. The CPU row is the frame
/// a tenth of them were faster than: whatever else the machine does only ever adds to it.
fn rows(samples: &Samples) -> Vec<(String, f32)> {
    let mut rows = vec![("cpu.render".to_owned(), quantile(samples.cpu.clone(), 0.1))];
    let Some(first) = samples.gpu.first() else {
        return rows;
    };
    let per_frame = |f: &dyn Fn(&[PassTiming]) -> f32| {
        median(samples.gpu.iter().map(|frame| f(frame)).collect())
    };
    let sum = |frame: &[PassTiming], label: &str| {
        let passes = frame
            .iter()
            .filter(|p| label.is_empty() || p.label == label);
        passes.map(|p| p.duration_ms).sum::<f32>()
    };
    rows.push(("gpu.passes".to_owned(), per_frame(&|f| sum(f, ""))));
    let end = |f: &[PassTiming]| f.last().map_or(0.0, |p| p.start_ms + p.duration_ms);
    rows.push(("gpu.span".to_owned(), per_frame(&end)));

    let mut labels: Vec<&str> = Vec::new();
    for pass in first {
        if !labels.contains(&pass.label.as_str()) {
            labels.push(&pass.label);
        }
    }
    for label in labels {
        let count = first.iter().filter(|p| p.label == label).count();
        let name = format!("  {label} x{count}");
        rows.push((name, per_frame(&|f| sum(f, label))));
    }
    rows
}

/// The middle value; 0 for none.
fn median(values: Vec<f32>) -> f32 {
    quantile(values, 0.5)
}

/// The value that the fraction `q` of `values` is below; 0 for none.
fn quantile(mut values: Vec<f32>, q: f32) -> f32 {
    values.sort_by(f32::total_cmp);
    let at = (values.len() as f32 * q) as usize;
    values.get(at).copied().unwrap_or(0.0)
}

/// The milliseconds by scene and row of a `--save` file.
fn parse(text: &str) -> HashMap<(String, String), f32> {
    let lines = text.lines().filter(|l| !l.starts_with('#'));
    lines
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let key = (fields.next()?.to_owned(), fields.next()?.to_owned());
            Some((key, fields.next()?.parse().ok()?))
        })
        .collect()
}

/// Add a line to the `--save` file.
fn append(path: &PathBuf, line: &str) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    Ok(writeln!(file, "{line}")?)
}

fn find_suite(name: &str) -> Option<&'static Suite> {
    SUITES.iter().find(|s| s.name == name)
}

/// Run every suite in a process of its own: each needs its own `AppConfig`.
fn run_all(args: &Args) -> Result<()> {
    if let Some(path) = &args.save {
        // The suites append to it.
        let _ = std::fs::remove_file(path);
    }
    let exe = std::env::current_exe()?;
    let mut failed = false;
    for suite in SUITES {
        warn_if_gpu_is_shared();
        let run = || {
            let mut command = Command::new(&exe);
            command.args(std::env::args_os().skip(1));
            Ok::<_, std::io::Error>(command.args(["--suite", suite.name]).status()?.success())
        };
        let mut passed = run()?;
        if !passed && args.compare.is_some() && args.save.is_none() {
            // One slow run may be the machine's doing; two in a row are the code's.
            println!("# {}: measuring once more", suite.name);
            passed = run()?;
        }
        failed |= !passed;
    }
    anyhow::ensure!(!failed, "a suite failed or got slower");
    Ok(())
}

/// Other programs computing on the GPU inflate the numbers; say so where `nvidia-smi` can
/// tell.
fn warn_if_gpu_is_shared() {
    let query = ["--query-compute-apps=name", "--format=csv,noheader"];
    let Ok(out) = Command::new("nvidia-smi").args(query).output() else {
        return;
    };
    let names = String::from_utf8_lossy(&out.stdout);
    let names: Vec<_> = names
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    if !names.is_empty() {
        println!("# warning: also computing on the GPU: {}", names.join(", "));
    }
}

fn main() -> Result<()> {
    env_logger::init();
    let args = ARGS.get_or_init(Args::parse);
    // The suites append to the saved file while later ones still read the baseline.
    anyhow::ensure!(
        args.save.is_none() || args.save != args.compare,
        "--save and --compare name the same file"
    );
    let Some(name) = &args.suite else {
        return run_all(args);
    };
    let Some(suite) = find_suite(name) else {
        let names: Vec<_> = SUITES.iter().map(|s| s.name).collect();
        anyhow::bail!("unknown suite {name:?}; there are {names:?}");
    };
    let mut config = AppConfig {
        title: format!("toolkit-bench {name}"),
        width: 1280,
        height: 720,
        vsync: false,
        preferred_features: wgpu::Features::TIMESTAMP_QUERY,
        ..Default::default()
    };
    (suite.configure)(&mut config);
    if args.window {
        run::<Windowed>(config)?;
    } else {
        run_headless(&config)?;
    }
    anyhow::ensure!(!SLOWER.load(Ordering::Relaxed), "{name} got slower");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(label: &str, start_ms: f32, duration_ms: f32) -> PassTiming {
        PassTiming {
            label: label.to_owned(),
            start_ms,
            duration_ms,
        }
    }

    #[test]
    fn rows_sum_passes_of_one_label_and_take_the_median_frame() {
        let frame = |scale: f32| {
            vec![
                pass("shadow.pass", 0.0, scale),
                pass("shadow.pass", 1.0 * scale, scale),
                pass("mesh.pass", 3.0 * scale, 2.0 * scale),
            ]
        };
        let samples = Samples {
            cpu: vec![5.0, 3.0, 4.0],
            gpu: vec![frame(1.0), frame(10.0), frame(2.0)],
        };
        let rows = rows(&samples);
        let want = [
            ("cpu.render", 3.0),
            ("gpu.passes", 8.0),
            ("gpu.span", 10.0),
            ("  shadow.pass x2", 4.0),
            ("  mesh.pass x1", 4.0),
        ];
        assert_eq!(rows.len(), want.len());
        for ((label, ms), (want_label, want_ms)) in rows.iter().zip(want) {
            assert_eq!((label.as_str(), *ms), (want_label, want_ms));
        }
    }

    #[test]
    fn saved_rows_parse_back() {
        let text = "# 3d: some adapter\n3d/cubes\tgpu.passes\t4.5\n3d/cubes\t  mesh.pass x1\t3\n";
        let rows = parse(text);
        let get = |label: &str| {
            rows.get(&("3d/cubes".to_owned(), label.to_owned()))
                .copied()
        };
        assert_eq!(get("gpu.passes"), Some(4.5));
        assert_eq!(get("  mesh.pass x1"), Some(3.0));
        assert_eq!(rows.len(), 2);
    }
}
