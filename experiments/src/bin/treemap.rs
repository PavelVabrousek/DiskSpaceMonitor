//! Experiment 3: can egui draw and hover about 20,000 treemap blocks smoothly?
//! Opens a window for about 15 seconds, then prints frame times and closes.
//! Usage: treemap [blocks]
use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Sense, Shape, Vec2};
use std::time::Instant;

const PHASE_SECS: f64 = 5.0;
const PHASES: [&str; 3] = ["separate rectangles", "one cached mesh", "new layout every frame"];

struct App {
    n: usize,
    sizes: Vec<f32>,
    rects: Vec<Rect>,
    mesh: std::sync::Arc<Mesh>,
    area: Rect,
    phase: usize,
    start: Instant,
    last: Option<Instant>,
    frames: [Vec<f64>; 3],
    cpu: [Vec<f64>; 3],
}

/// Splits the list in two halves of similar total size, along the longer side.
fn layout(sizes: &[f32], r: Rect, out: &mut Vec<Rect>) {
    if sizes.len() == 1 {
        out.push(r);
        return;
    }
    let total: f32 = sizes.iter().sum();
    let (mut acc, mut k) = (0.0, 0);
    while k < sizes.len() - 1 && (k == 0 || acc + sizes[k] / 2.0 < total / 2.0) {
        acc += sizes[k];
        k += 1;
    }
    let f = acc / total;
    let (a, b) = if r.width() >= r.height() {
        r.split_left_right_at_fraction(f)
    } else {
        r.split_top_bottom_at_fraction(f)
    };
    layout(&sizes[..k], a, out);
    layout(&sizes[k..], b, out);
}

fn color(i: usize) -> Color32 {
    let h = (i as u32).wrapping_mul(2654435761);
    Color32::from_rgb(60 + (h >> 24) as u8 / 2, 60 + (h >> 16) as u8 / 2, 60 + (h >> 8) as u8 / 2)
}

fn mesh(rects: &[Rect]) -> Mesh {
    let mut m = Mesh::default();
    for (i, r) in rects.iter().enumerate() {
        m.add_colored_rect(r.shrink(0.5), color(i));
    }
    m
}

impl App {
    fn relayout(&mut self, area: Rect) {
        self.rects.clear();
        layout(&self.sizes, area, &mut self.rects);
        self.mesh = mesh(&self.rects).into();
        self.area = area;
    }

    fn report(&mut self) {
        println!("blocks: {}", self.n);
        for (i, name) in PHASES.iter().enumerate() {
            let f = &mut self.frames[i];
            let c = &mut self.cpu[i];
            f.sort_by(f64::total_cmp);
            c.sort_by(f64::total_cmp);
            if f.is_empty() || c.is_empty() {
                println!("{name}: no frames");
                continue;
            }
            let p = |v: &[f64], q: f64| v[((v.len() - 1) as f64 * q) as usize];
            println!(
                "{name}: {} frames, frame median {:.1} ms, 99% {:.1} ms; our own drawing code median {:.2} ms, 99% {:.2} ms",
                f.len(), p(f, 0.5), p(f, 0.99), p(c, 0.5), p(c, 0.99)
            );
        }
        #[cfg(windows)]
        println!("peak memory: {:.0} MB", dsm_experiments::peak_mb());
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let now = Instant::now();
        let t = self.start.elapsed().as_secs_f64();
        let phase = (t / PHASE_SECS) as usize;
        if phase >= PHASES.len() {
            if self.phase < PHASES.len() {
                self.phase = PHASES.len();
                self.report();
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        // The first half second of each phase is warm-up.
        let measured = t - phase as f64 * PHASE_SECS > 0.5 && phase == self.phase;
        if let (Some(l), true) = (self.last, measured) {
            self.frames[phase].push((now - l).as_secs_f64() * 1e3);
        }
        self.last = Some(now);
        self.phase = phase;

        ui.label(format!("Test {} of 3: {}. This window closes by itself.", phase + 1, PHASES[phase]));
        let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let c0 = Instant::now();
        if area != self.area || phase == 2 {
            self.relayout(area);
        }
        let paint = ui.painter_at(area);
        if phase == 0 {
            paint.extend(self.rects.iter().enumerate().map(|(i, r)| Shape::rect_filled(r.shrink(0.5), 0.0, color(i))));
        } else {
            paint.add(Shape::Mesh(self.mesh.clone()));
        }
        // Simulated pointer, so the hover test runs without anyone moving the mouse.
        let a = t as f32 * 1.7;
        let p: Pos2 = area.center() + Vec2::new(a.cos() * area.width() * 0.4, (a * 1.3).sin() * area.height() * 0.4);
        if let Some(r) = self.rects.iter().find(|r| r.contains(p)) {
            paint.rect_filled(*r, 0.0, Color32::WHITE);
        }
        if measured {
            self.cpu[phase].push(c0.elapsed().as_secs_f64() * 1e3);
        }
        ui.ctx().request_repaint();
    }
}

fn main() -> eframe::Result {
    let n = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(20_000usize).max(1);
    // Skewed sizes, like real folders: a few large items and many small ones.
    let sizes = (0..n).map(|i| 1.0 / (i as f32 + 20.0).powf(0.7)).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]),
        ..Default::default()
    };
    eframe::run_native("DiskSpaceMonitor treemap experiment", options, Box::new(move |_| {
        Ok(Box::new(App {
            n, sizes, rects: vec![], mesh: Default::default(), area: Rect::NOTHING, phase: 0,
            start: Instant::now(), last: None, frames: Default::default(), cpu: Default::default(),
        }))
    }))
}
