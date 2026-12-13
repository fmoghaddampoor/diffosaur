//! Embedded sample data so the app is demonstrable on first launch,
//! offline, on desktop and in the browser.

use crate::diff::CommitInfo;

pub const SAMPLE_TITLE: &str = "Sample: main … feature/greeting";

pub const SAMPLE_DIFF: &str = "\
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,7 +1,9 @@
 fn main() {
-    println!(\"hello\");
+    let name = std::env::args().nth(1).unwrap_or_else(|| \"world\".into());
+    println!(\"hello, {name}!\");
+    println!(\"rendered entirely on the GPU\");
 }
 
 fn unused() {
     // TODO: remove me
 }
diff --git a/README.md b/README.md
index 3333333..4444444 100644
--- a/README.md
+++ b/README.md
@@ -1,6 +1,12 @@
 # Diffosaur
 
-A small diff viewer.
+A **GPU-rendered** diff viewer written in *Rust* with `egui` + `wgpu`.
+Every pixel is drawn by the GPU, on desktop and in the browser.
 
 ## Features
 
-- Unified view
+- Unified **and** side-by-side view
+- Compare local and remote branches, like [GitHub](https://github.com)
+- Light and dark themes
+- [x] Markdown preview
+- [ ] Syntax highlighting
+
+```rust
+fn main() {
+    println!(\"hello, GPU\");
+}
+```
diff --git a/assets/logo.png b/assets/logo.png
index 5555555..6666666 100644
Binary files a/assets/logo.png and b/assets/logo.png differ
diff --git a/src/old_helper.rs b/src/old_helper.rs
deleted file mode 100644
index 7777777..0000000
--- a/src/old_helper.rs
+++ /dev/null
@@ -1,3 +0,0 @@
-pub fn helper() -> i32 {
-    42
-}
";

pub fn sample_commits() -> Vec<CommitInfo> {
    vec![
        CommitInfo {
            hash: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            short_hash: "a1b2c3d".into(),
            parents: vec!["e4f5a6b7c8d9e4f5a6b7c8d9e4f5a6b7c8d9e4f5".into()],
            author: "Farzad".into(),
            date: "2026-12-12".into(),
            subject: "Add Markdown preview and viewed-eye toggles".into(),
        },
        CommitInfo {
            hash: "e4f5a6b7c8d9e4f5a6b7c8d9e4f5a6b7c8d9e4f5".into(),
            short_hash: "e4f5a6b".into(),
            parents: vec!["17a8b9c0d1e217a8b9c0d1e217a8b9c0d1e217a8".into()],
            author: "Farzad".into(),
            date: "2026-12-11".into(),
            subject: "Refresh logo colours".into(),
        },
        CommitInfo {
            hash: "17a8b9c0d1e217a8b9c0d1e217a8b9c0d1e217a8".into(),
            short_hash: "17a8b9c".into(),
            parents: Vec::new(),
            author: "Farzad".into(),
            date: "2026-12-10".into(),
            subject: "Greet by name and drop the old helper".into(),
        },
    ]
}

/// Synthetic before/after "logo" pixels for the sample image file, so the
/// image viewer (side-by-side / slider / toggle) works offline.
/// Returns `(width, height, rgba_before, rgba_after)`.
pub fn sample_logo_pixels() -> (u32, u32, Vec<u8>, Vec<u8>) {
    let (w, h) = (320u32, 200u32);
    let mut before = vec![0u8; (w * h * 4) as usize];
    let mut after = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            // Before: dull grey-blue gradient with a square.
            let in_square = (110..210).contains(&x) && (50..150).contains(&y);
            let (r, g, b) = if in_square {
                (90, 100, 120)
            } else {
                (200, 205, 215)
            };
            before[i..i + 4].copy_from_slice(&[r, g, b, 255]);
            // After: green gradient with a circle and a stripe.
            let dx = x as i32 - 160;
            let dy = y as i32 - 100;
            let in_circle = dx * dx + dy * dy < 55 * 55;
            let stripe = (150..170).contains(&y);
            let (r, g, b) = if in_circle {
                (31, 136, 61)
            } else if stripe {
                (47, 129, 247)
            } else {
                (220, 245, 228)
            };
            after[i..i + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    (w, h, before, after)
}

/// Files each sample commit touches, so clicking a sample commit loads
/// a plausible subset of the sample diff instead of a dead click.
/// Index matches `sample_commits()` order (newest first).
pub fn sample_commit_files(index: usize) -> &'static [&'static str] {
    match index {
        0 => &["README.md"],
        1 => &["assets/logo.png"],
        _ => &["src/main.rs", "src/old_helper.rs"],
    }
}
