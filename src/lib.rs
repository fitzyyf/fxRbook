pub mod model;
pub mod casting;
pub mod epub;
pub mod paginate;
pub mod text_metrics;
pub mod pdf_reflow;
pub mod pdf_prerender_bg;
pub mod translate;
pub mod samples;
pub mod persist;
pub mod credentials;
pub mod reading_focus;
pub mod tombstones;
pub mod theme;

#[cfg(target_os = "macos")]
pub mod pdf_engine;
pub mod ad_clean;
pub mod book_session;
pub mod tts;
pub mod state;
pub mod state_ext;
pub mod ui_kit;
pub mod views_left;
pub mod views_center;
pub mod library_manage;
pub mod system_fonts;
pub mod views_bubbles;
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
pub mod external_sync;
pub mod zlib_client;
pub mod zlib_ui;
pub mod icloud_store;
pub(crate) mod icloud_ui;
pub(crate) mod views_sync;
pub(crate) mod views_zlib;
mod views_settings;
pub mod weread_api;
pub mod sync_ui;

#[cfg(test)]
mod external_sync_tests;

#[cfg(test)]
mod icloud_ui_tests;

#[cfg(test)]
mod sync_selftest_tests;

#[cfg(test)]
mod zlib_ui_tests;

#[cfg(test)]
mod update_stable_tests;

#[cfg(test)]
mod trans_highlight_tests;

#[cfg(test)]
mod ui_style_tests;

#[cfg(test)]
mod borrowed_design_tests;

#[cfg(test)]
mod ui_heuristics_tests;

#[cfg(test)]
mod ad_clean_tests;

#[cfg(test)]
mod reading_experience_tests;

#[cfg(test)]
mod tech_borrow_tests;

#[cfg(test)]
mod font_pdf_apply_tests;

#[cfg(test)]
mod ux_polish_tests;

#[cfg(test)]
mod pill_bar_tests;
