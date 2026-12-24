//! The binary: run the CAD Studio application. The welcome window is the
//! main window, so its geometry seeds the application settings; every
//! project window sizes its own `window::open` (upstream
//! `.defaultSize(1320, 840)`, CADStudioApp.swift:25).

use app::cli::Invocation;
use app::instance::{Answer, Flags, hand_over};
use cosmic::app as cosmic_app;
use cosmic::iced::Size;

fn main() -> cosmic::iced::Result {
    // Answered before any window opens: packaging checks run the binary on
    // hosts without a display.
    match app::cli::parse(std::env::args_os().skip(1)) {
        Invocation::Launch => {}
        Invocation::Help => {
            print!("{}", app::cli::HELP);
            return Ok(());
        }
        Invocation::Version => {
            println!("cad-studio {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Invocation::UnknownOption(option) => {
            eprintln!("cad-studio: unknown option '{option}'\nTry 'cad-studio --help'.");
            std::process::exit(2);
        }
    }
    // A drive script belongs to the copy it was started with.
    let alone = std::env::var_os("CAD_STUDIO_DRIVE").is_some();
    let answer = if alone { Answer::Silent } else { hand_over() };
    if answer == Answer::Taken {
        return Ok(());
    }
    // The persisted language override applies at THIS launch boundary —
    // upstream's `AppleLanguages` next-launch semantics: select before any
    // fl! string resolves, never again (the settings window writes the
    // field; a restart picks it up).
    let language = app::settings_store::SettingsStore::global().load().language;
    app::localize::localize_with_override(language.as_deref());
    let settings = cosmic_app::Settings::default().size(Size::new(
        app::windows::welcome::ACTIONS_WIDTH + app::windows::welcome::RECENTS_WIDTH,
        app::windows::welcome::WINDOW_HEIGHT,
    ));
    match answer {
        // the name on the bus stays with the copy that does not answer
        Answer::Silent => cosmic_app::run::<app::app::CadStudio>(settings, Flags),
        _ => cosmic_app::run_single_instance::<app::app::CadStudio>(settings, Flags),
    }
}
