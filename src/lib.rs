//! Diffosaur: a git diff viewer rendered entirely by the GPU
//! (egui + wgpu) on desktop and in the browser.

pub mod app;
pub mod cli;
pub mod diff;
pub mod markdown;
pub mod mcp;
pub mod regen;
pub mod sample;
pub mod selection;
pub mod syntax;
pub mod theme;

pub use app::DiffViewerApp;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

/// Web entry point used by `index.html` (trunk).
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct WebHandle {
    runner: eframe::WebRunner,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WebHandle {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        eframe::WebLogger::init(log::LevelFilter::Info).ok();
        Self {
            runner: eframe::WebRunner::new(),
        }
    }

    #[wasm_bindgen]
    pub async fn start(
        &self,
        canvas: eframe::web_sys::HtmlCanvasElement,
    ) -> Result<(), wasm_bindgen::JsValue> {
        // Deep link: ?provider=github&repo=owner/repo&base=main&head=feature
        let query = eframe::web_sys::window()
            .and_then(|w| w.location().search().ok())
            .unwrap_or_default();
        let config = cli::parse_query(&query);
        let has_deep_link = !config.provider.is_empty()
            && (config.repo.is_some() || config.base.is_some() || config.head.is_some());
        let mut web_options = eframe::WebOptions::default();
        web_options.renderer = eframe::Renderer::Wgpu;
        self.runner
            .start(
                canvas,
                web_options,
                Box::new(move |cc| {
                    let app = DiffViewerApp::new(cc);
                    let app = if has_deep_link {
                        app.with_launch_config(config.clone())
                    } else {
                        app
                    };
                    Ok(Box::new(app))
                }),
            )
            .await
    }

    #[wasm_bindgen]
    pub fn destroy(&self) {
        self.runner.destroy();
    }
}
