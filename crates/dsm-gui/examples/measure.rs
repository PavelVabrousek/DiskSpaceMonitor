//! Measures how smoothly the real window runs: scans a folder, moves through the results with
//! made-up mouse and keyboard input, prints frame times and closes.
//!
//! `cargo run --release -p dsm-gui --example measure -- C:\`
//!
//! With `--still` it adds no input and draws only when needed, like an untouched window.

#[cfg(windows)]
fn main() -> eframe::Result {
    windows::run()
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod windows {
    use dsm_core::path::WinPath;
    use dsm_core::scan::Phase;
    use dsm_gui::App;
    use eframe::egui::{self, Event, Key, Modifiers, ViewportCommand, pos2};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct Measure {
        app: App,
        start: Instant,
        last: Instant,
        settled: Option<Instant>,
        frames: u32,
        still: bool,
        phase: Option<Phase>,
        printed: bool,
        /// Time between frames and time spent drawing, during the scan and after it.
        gaps: [Vec<Duration>; 2],
        work: [Vec<Duration>; 2],
    }

    fn line(name: &str, v: &mut [Duration]) {
        v.sort();
        let at =
            |p: usize| v.get(v.len().saturating_sub(1) * p / 1000).copied().unwrap_or_default().as_secs_f64() * 1e3;
        println!(
            "{name}: {} frames, median {:.1} ms, 99 % {:.1} ms, longest {:.1} ms",
            v.len(),
            at(500),
            at(990),
            at(1000)
        );
    }

    impl eframe::App for Measure {
        fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
            self.frames += 1;
            if self.still {
                return;
            }
            let n = self.frames;
            // Mouse circles over the treemap, and every few frames the selection moves on.
            let t = n as f32 / 40.0;
            input.events.push(Event::PointerMoved(pos2(760.0 + 200.0 * t.cos(), 330.0 + 180.0 * t.sin())));
            if self.settled.is_some() && n.is_multiple_of(12) {
                let key = [Key::ArrowDown, Key::ArrowRight, Key::ArrowDown, Key::ArrowDown][(n / 12 % 4) as usize];
                for pressed in [true, false] {
                    input.events.push(Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            let phase = usize::from(self.settled.is_some());
            let now = Instant::now();
            // The first frames include opening the window.
            if self.frames > 20 {
                self.gaps[phase].push(now - self.last);
            }
            self.last = now;
            self.app.ui(ui, frame);
            if self.frames > 20 {
                self.work[phase].push(now.elapsed());
            }
            if self.phase != self.app.phase() {
                self.phase = self.app.phase();
                println!("{:.1} s: {:?}", self.start.elapsed().as_secs_f64(), self.phase);
            }
            if self.settled.is_none() && self.app.is_settled() {
                self.settled = Some(now);
                println!("scan shown completely after {:.1} s", self.start.elapsed().as_secs_f64());
            }
            let time = Duration::from_secs(if self.still { 1 } else { 12 });
            if !self.printed && self.settled.is_some_and(|s| s.elapsed() > time) {
                self.printed = true;
                line("time between frames during the scan", &mut self.gaps[0]);
                line("drawing during the scan", &mut self.work[0]);
                line("time between frames while moving through results", &mut self.gaps[1]);
                line("drawing while moving through results", &mut self.work[1]);
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            if self.still {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            } else {
                ui.ctx().request_repaint();
            }
        }
    }

    pub fn run() -> eframe::Result {
        dsm_windows::show_cloud_placeholders();
        let folder = std::env::args().nth(1).unwrap_or_else(|| r"C:\".into());
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1360.0, 860.0]),
            ..Default::default()
        };
        eframe::run_native(
            "DiskSpaceMonitor measurement",
            options,
            Box::new(move |cc| {
                let os = Arc::new(dsm_windows::Windows);
                let mut app = App::new(&cc.egui_ctx, os.clone(), os);
                app.scan(vec![WinPath::from(folder.as_str())]);
                let now = Instant::now();
                Ok(Box::new(Measure {
                    app,
                    start: now,
                    last: now,
                    settled: None,
                    frames: 0,
                    still: std::env::args().any(|a| a == "--still"),
                    phase: None,
                    printed: false,
                    gaps: Default::default(),
                    work: Default::default(),
                }))
            }),
        )
    }
}
