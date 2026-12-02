//! Latency and frame-cost benchmark.
//!
//! `cargo run --release -p bca-term --example latency [-- --samples N] [-- <program> <args…>]`
//!
//! 1. Keypress → echo → repaint: types a character into a local shell (cmd.exe on Windows, sh elsewhere), waits for
//!    the frame that shows the cursor advanced, records the time from the keypress to that frame's paint, erases it
//!    with Backspace, repeats. Prints median and p95.
//! 2. Full redraw: fills the screen with 256-colour text and times layout + shaping + paint per frame, once with the
//!    text unchanged between frames (shaping cache hits) and once with every row changing every frame.
//!
//! The window opens without activating, so it doesn't take focus from whatever you're doing.
use bca_term::alacritty_terminal::vte::ansi::Processor;
use bca_term::layout::FrameLayout;
use bca_term::{FrameTiming, GridSize, Session, TerminalView};
use gpui::{App, AsyncApp, Bounds, Entity, WindowBounds, WindowOptions, prelude::*, px, size};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Probe {
    frames: u64,
    cursor: Option<(usize, usize)>,
    painted_at: Option<Instant>,
    rows: usize,
    cols: usize,
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

fn summary(name: &str, mut v: Vec<Duration>) {
    v.sort();
    println!(
        "{name:<34} n={:<4} median {:>7.2} ms   p95 {:>7.2} ms   max {:>7.2} ms",
        v.len(),
        percentile(&v, 0.5).as_secs_f64() * 1e3,
        percentile(&v, 0.95).as_secs_f64() * 1e3,
        v.last().copied().unwrap_or_default().as_secs_f64() * 1e3,
    );
}

async fn sleep(cx: &mut AsyncApp, d: Duration) {
    cx.background_executor().timer(d).await;
}

/// Polls until `cond` holds for the probe (painted after `since`), or `timeout`.
async fn wait_for(
    cx: &mut AsyncApp,
    probe: &Rc<RefCell<Probe>>,
    since: Instant,
    timeout: Duration,
    cond: impl Fn(&Probe) -> bool,
) -> Option<Instant> {
    let deadline = Instant::now() + timeout;
    loop {
        {
            let p = probe.borrow();
            if let Some(at) = p.painted_at
                && at >= since
                && cond(&p)
            {
                return Some(at);
            }
        }
        if Instant::now() > deadline {
            return None;
        }
        sleep(cx, Duration::from_micros(250)).await;
    }
}

fn screen(rows: usize, cols: usize, seed: usize) -> String {
    let mut s = String::from("\x1b[H");
    for row in 0..rows {
        // A per-frame stamp makes every line new text, so nothing comes from the shaping cache.
        s.push_str(&format!("\x1b[{};1H{seed:06}", row + 1));
        for col in 6..cols {
            let ch = (b'!' + ((row * 7 + col + seed) % 90) as u8) as char;
            s.push_str(&format!("\x1b[38;5;{}m{ch}", (row + col + seed) % 256));
        }
    }
    s.push_str("\x1b[0m");
    s
}

async fn frame_bench(
    cx: &mut AsyncApp,
    view: &Entity<TerminalView>,
    probe: &Rc<RefCell<Probe>>,
    changing: bool,
    frames: usize,
) -> Vec<FrameTiming> {
    let mut parser: Processor = Processor::new();
    let (rows, cols) = {
        let p = probe.borrow();
        (p.rows, p.cols)
    };
    let mut timings = Vec::new();
    for i in 0..frames {
        let seed = if changing { i } else { 0 };
        let since = Instant::now();
        view.update(cx, |v, cx| {
            parser.advance(&mut *v.session().term().lock(), screen(rows, cols, seed).as_bytes());
            cx.notify();
        });
        if wait_for(cx, probe, since, Duration::from_secs(2), |_| true).await.is_some() && i >= 3 {
            timings.push(view.read_with(cx, |v, _| v.last_frame_timing()));
        }
    }
    timings
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut samples = 200usize;
    let mut program: Vec<String> = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == "--samples" {
            samples = it.next().and_then(|n| n.parse().ok()).unwrap_or(samples);
        } else {
            program.push(a);
        }
    }
    if program.is_empty() {
        program = if cfg!(windows) {
            vec!["cmd.exe".into(), "/Q".into(), "/K".into(), "prompt $G".into()]
        } else {
            vec!["sh".into()]
        };
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1240.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: false,
            inactive_frame_interval: None,
            low_power_frame_interval: None,
            thermal_frame_interval: None,
            ..Default::default()
        };
        let probe = Rc::new(RefCell::new(Probe::default()));
        let hook_probe = probe.clone();
        let program = program.clone();
        let window = cx
            .open_window(options, move |window, cx| {
                let argv: Vec<&str> = program.iter().skip(1).map(String::as_str).collect();
                let session =
                    Session::spawn(&program[0], &argv, GridSize { cols: 200, rows: 60 }).expect("start the shell");
                cx.new(|cx| {
                    let mut view = TerminalView::new(session, window, cx);
                    view.set_font(if cfg!(windows) { "Cascadia Mono" } else { "Menlo" }, px(10.), Some(px(14.)), cx);
                    view.set_paint_hook(Some(Box::new(move |frame: &FrameLayout, at| {
                        let mut p = hook_probe.borrow_mut();
                        p.frames += 1;
                        p.cursor = frame.cursor.as_ref().map(|c| (c.row, c.col));
                        p.painted_at = Some(at);
                        p.rows = frame.rows;
                        p.cols = frame.cols;
                    })));
                    view
                })
            })
            .unwrap();
        let view = window.update(cx, |_, _, cx| cx.entity()).unwrap();

        cx.spawn(async move |cx| {
            // Let the shell start and print its prompt.
            sleep(cx, Duration::from_secs(3)).await;
            let base = probe.borrow().cursor;
            let Some((row, col)) = base else {
                eprintln!("no cursor painted; is the window visible?");
                cx.update(|cx| cx.quit());
                return;
            };
            let (rows, cols) = (probe.borrow().rows, probe.borrow().cols);
            println!("grid {cols}x{rows}, prompt at row {row} col {col}");

            let mut latencies = Vec::new();
            let mut timeouts = 0;
            for i in 0..samples {
                let t0 = Instant::now();
                view.update(cx, |v, cx| v.send_text("x", cx));
                match wait_for(cx, &probe, t0, Duration::from_secs(1), |p| p.cursor == Some((row, col + 1))).await {
                    Some(at) => latencies.push(at - t0),
                    None => timeouts += 1,
                }
                let t1 = Instant::now();
                view.update(cx, |v, cx| v.send_text("\x7f", cx));
                wait_for(cx, &probe, t1, Duration::from_secs(1), |p| p.cursor == Some((row, col))).await;
                // Vary the phase against the display's refresh.
                sleep(cx, Duration::from_millis(5 + (i as u64 * 7) % 19)).await;
            }
            println!();
            summary("keypress -> echo -> paint", latencies);
            if timeouts > 0 {
                println!("  ({timeouts} samples timed out)");
            }

            for (name, changing) in [("full redraw, unchanged text", false), ("full redraw, every row changes", true)] {
                let timings = frame_bench(cx, &view, &probe, changing, 123).await;
                println!();
                summary(&format!("{name}: layout"), timings.iter().map(|t| t.layout).collect());
                summary(&format!("{name}: shape"), timings.iter().map(|t| t.shape).collect());
                summary(&format!("{name}: paint"), timings.iter().map(|t| t.paint).collect());
                summary(&format!("{name}: total"), timings.iter().map(|t| t.layout + t.shape + t.paint).collect());
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
