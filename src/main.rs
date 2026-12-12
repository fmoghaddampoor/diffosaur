//! Native entry point: GUI, `--summary` headless JSON, or `mcp` server.

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = match diffosaur::cli::parse_args(&args) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if config.help {
        println!("{}", diffosaur::cli::HELP);
        return Ok(());
    }
    if config.mcp {
        std::process::exit(diffosaur::mcp::run_mcp_server());
    }
    if config.summary {
        match diffosaur::cli::compute_summary(&config) {
            Ok(summary) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary).unwrap_or_default()
                );
                return Ok(());
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    let has_launch = config.patch_text.is_some()
        || config.repo.is_some()
        || config.base.is_some()
        || config.head.is_some();
    let mut native_options = eframe::NativeOptions::default();
    native_options.renderer = eframe::Renderer::Wgpu;
    native_options.viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([760.0, 520.0])
        .with_title("Diffosaur");
    eframe::run_native(
        "Diffosaur",
        native_options,
        Box::new(move |cc| {
            let app = diffosaur::DiffViewerApp::new(cc);
            let app = if has_launch {
                app.with_launch_config(config.clone())
            } else {
                app
            };
            Ok(Box::new(app))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {}
