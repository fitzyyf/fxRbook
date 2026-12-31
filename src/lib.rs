pub mod model;
pub mod casting;
pub mod epub;
pub mod paginate;
pub mod translate;
pub mod samples;
pub mod persist;
pub mod theme;

#[cfg(target_os = "macos")]
pub mod pdf_engine;
pub mod book_session;
pub mod tts;
pub mod state;
pub mod state_ext;
pub mod ui_kit;
pub mod views_left;
pub mod views_center;
pub mod views_right;
pub mod app;
pub mod preview;
#[cfg(test)]
mod ui_tests;
pub mod edge_drm;
pub mod edge_voices;
pub mod edge_tts;
pub mod pdf_ocr_bg;
#[cfg(test)]
mod regression_tests;
pub mod delta;
pub mod updater_net;
pub mod updater;

#[cfg(test)]
mod updater_tests;
pub mod updater_ablation;
