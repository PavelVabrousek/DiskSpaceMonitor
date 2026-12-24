# DiskSpaceMonitor

A local Windows app, written in Rust, that shows which folders and file types use the space on a disk and helps to reclaim it safely.

**Status:** the architecture is approved and the app is not built yet. `experiments/` holds three small throwaway programs that check the riskiest parts of the design:

| Program | Question | What it touches |
| --- | --- | --- |
| `scan <folder> [threads]` | How fast is a folder walk without administrator rights? | Read-only |
| `recycle` | Does Windows recycle a file while it is held open? | Only files it creates in a new temp folder, which then go to the Recycle Bin |
| `treemap [blocks]` | Is a treemap of 20,000 blocks smooth in egui? | Nothing; opens a window for 15 seconds |

Run one on Windows with `cargo run --release --bin scan -- C:\` from the `experiments` folder.
