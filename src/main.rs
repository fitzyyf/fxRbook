use std::path::PathBuf;

fn main() -> Result<(), cpui::Error> {
    let args: Vec<String> = std::env::args().collect();
    let mut initial_open: Option<PathBuf> = None;
    let mut data_dir_override: Option<PathBuf> = None;
    let mut start_page: Option<usize> = None;
    let mut show_left: Option<bool> = None;
    let mut right_tab_tr = false;
    let mut silent_tts = false;
    let mut shelf_mode = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--open" if i + 1 < args.len() => {
                initial_open = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--data-dir" if i + 1 < args.len() => {
                data_dir_override = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--page" if i + 1 < args.len() => {
                start_page = args[i + 1].parse::<usize>().ok().map(|p| p.saturating_sub(1));
                i += 1;
            }
            "--toc" => show_left = Some(true),
            "--shelf" => {
                shelf_mode = true;
            }
            "--translate" => right_tab_tr = true,
            "--silent-tts" => silent_tts = true,
            arg if !arg.starts_with("--") => {
                if initial_open.is_none() {
                    initial_open = Some(PathBuf::from(arg));
                }
            }
            _ => {}
        }
        i += 1;
    }

    let data_dir = data_dir_override.unwrap_or_else(fxrbook::persist::default_data_dir);
    let auto_open = initial_open.is_none() && !shelf_mode;
    let dark = fxrbook::persist::load_settings(&data_dir).paper_theme.is_night();
    let mut app = fxrbook::state::ReaderApp::new(data_dir, auto_open, initial_open);
    app.force_silent_tts = app.force_silent_tts || silent_tts;
    if let Some(sl) = show_left {
        app.show_left = sl;
    }
    if right_tab_tr {
        app.right_tab = fxrbook::state::RightTab::Translate;
        app.bubble_kind = 2;
    }
    if let Some(p) = start_page {
        app.go_to_page(p, false);
    }

    cpui::run(fxrbook::app::build_options(dark), app)
}
