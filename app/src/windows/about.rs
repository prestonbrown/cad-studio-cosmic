//! The About and Keyboard shortcuts windows. About carries what COSMIC's
//! About drawer does, in its order; the shortcut list is built from the
//! tables the key routers read.

use cosmic::Element;
use cosmic::iced::Length;
use cosmic::iced::font::Weight;
use cosmic::widget::about::About;
use cosmic::widget::{Column, container, scrollable};

use crate::app::{APP_BINDINGS, AppCommand};
use crate::shortcuts::KeyBind;
use crate::ui::{self, Backdrop, Tone, form};
use crate::windows::project::{self, Command};
use crate::{fl, typography};

/// The upstream cad-studio release this port is based on; About and the
/// metainfo description both state it.
pub const UPSTREAM_BASE: &str = "1.2.0";

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = "https://github.com/prestonbrown/cad-studio-cosmic";

pub const SIZE: (f32, f32) = (360.0, 860.0);
pub const SHORTCUTS_SIZE: (f32, f32) = (480.0, 640.0);

/// The version line the welcome window and About both show.
pub fn version_text() -> String {
    fl!("versione", version = VERSION)
}

/// The label of the menu entry and the welcome window's link.
pub fn entry_label() -> String {
    format!("{}…", fl!("informazioni-su-cad-studio"))
}

pub fn info() -> About {
    About::default()
        .name(fl!("cad-studio"))
        .icon(cosmic::widget::icon::from_name(crate::sheets::APP_ICON))
        .version(version_text())
        .author("Preston Brown")
        .license("MIT")
        .license_url("https://spdx.org/licenses/MIT")
        .links([
            (fl!("about-repository"), REPOSITORY.to_string()),
            (fl!("about-support"), format!("{REPOSITORY}/issues")),
        ])
        .comments(fl!("about-summary"))
        .copyright(format!(
            "{}\n{}\n\n{}",
            fl!("about-upstream-base", base = UPSTREAM_BASE),
            fl!("about-credit"),
            fl!("about-copyright")
        ))
}

pub fn view<'a, Message: Clone + 'static>(
    about: &'a About,
    on_url: impl Fn(&'a str) -> Message + 'a,
) -> Element<'a, Message> {
    window_body(cosmic::widget::about(about, on_url))
}

fn window_body<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let padded = container(content).padding([8.0, form::MARGIN, 24.0, form::MARGIN]);
    container(scrollable(padded))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::theme::Container::WindowBackground)
        .into()
}

fn app_label(command: AppCommand) -> String {
    match command {
        AppCommand::NewProject => fl!("crea-nuovo-progetto"),
        AppCommand::OpenProject => fl!("apri-progetto"),
        AppCommand::Welcome => fl!("finestra-di-benvenuto"),
        AppCommand::Settings => fl!("settings"),
        AppCommand::Shortcuts => fl!("shortcuts-title"),
        AppCommand::About => fl!("informazioni-su-cad-studio"),
        AppCommand::CloseWindow => fl!("chiudi-finestra"),
        AppCommand::Quit => fl!("esci"),
        AppCommand::ToggleFullscreen => fl!("shortcuts-fullscreen"),
    }
}

fn project_label(command: Command) -> String {
    use viewer::render::camera::Preset;
    match command {
        Command::ShowChat => fl!("mostra-o-nascondi-la-chat"),
        Command::FocusChat => fl!("vai-alla-chat"),
        Command::WriteMessage => fl!("scrivi-un-messaggio"),
        Command::FocusModel => fl!("vai-al-viewer-3d"),
        Command::FocusSchematic => fl!("vai-alla-schematica-2d"),
        Command::ToggleParameters => fl!("shortcuts-parameters"),
        Command::LayoutChatLeading => fl!("chat-a-sinistra"),
        Command::LayoutChatTrailing => fl!("chat-a-destra"),
        Command::LayoutChatBottom => fl!("chat-in-basso"),
        Command::LayoutThreeColumns => fl!("tre-colonne"),
        Command::ViewerPreset(Preset::Iso) => fl!("vista-isometrica"),
        Command::ViewerPreset(Preset::Front) => fl!("vista-frontale"),
        Command::ViewerPreset(Preset::Top) => fl!("vista-dall-alto"),
        Command::ViewerPreset(Preset::Right) => fl!("vista-da-destra"),
        Command::ViewerFit => fl!("adatta-alla-vista"),
        Command::SchematicZoomIn => fl!("ingrandisci"),
        Command::SchematicZoomOut => fl!("riduci"),
        Command::SchematicFit => fl!("adatta-alla-finestra"),
        Command::SchematicActualSize => fl!("shortcuts-actual-size"),
        Command::Build => fl!("compila-modello"),
        Command::Stop => fl!("stop"),
        Command::Export => fl!("esporta-pacchetto-2"),
        Command::Reveal => fl!("mostra-nel-finder"),
        Command::OpenInSlicer => fl!("apri-in-slicer"),
        Command::ProjectSettings => fl!("project-settings"),
        Command::App(command) => app_label(command),
    }
}

/// Each command once, in table order, with its keys joined. Opening this
/// list answers to several spellings of one chord, so it shows the first.
fn rows<C: Copy + PartialEq>(
    table: impl Iterator<Item = (KeyBind, C)>,
    first_only: impl Fn(C) -> bool,
) -> Vec<(C, String)> {
    let mut rows: Vec<(C, String)> = Vec::new();
    for (key, command) in table {
        match rows.iter_mut().find(|(seen, _)| *seen == command) {
            Some((_, keys)) if !first_only(command) => {
                keys.push_str(" / ");
                keys.push_str(&key.to_string());
            }
            Some(_) => {}
            None => rows.push((command, key.to_string())),
        }
    }
    rows
}

/// Every key the app answers to, as `(group, [(action, keys)])`.
pub fn groups() -> Vec<(String, Vec<(String, String)>)> {
    let app = rows(APP_BINDINGS.iter().cloned(), |c| c == AppCommand::Shortcuts)
        .into_iter()
        .map(|(c, keys)| (app_label(c), keys))
        .collect();
    let in_project = rows(project::key_table(), |_| false)
        .into_iter()
        .map(|(c, keys)| (project_label(c), keys))
        .collect();
    let fixed = |list: &[(String, &str)]| {
        list.iter()
            .map(|(label, keys)| (label.clone(), keys.to_string()))
            .collect()
    };
    vec![
        (fl!("shortcuts-group-app"), app),
        (fl!("shortcuts-group-project"), in_project),
        (
            fl!("shortcuts-group-viewer"),
            fixed(&[
                (fl!("shortcuts-play"), "Space"),
                (fl!("shortcuts-clear-measure"), "Escape"),
            ]),
        ),
        (
            fl!("shortcuts-group-chat"),
            fixed(&[
                (fl!("shortcuts-send"), "Enter"),
                (fl!("shortcuts-newline"), "Shift + Enter"),
                (fl!("shortcuts-paste"), "Ctrl + V"),
            ]),
        ),
        (
            fl!("shortcuts-group-dialogs"),
            fixed(&[(fl!("shortcuts-confirm"), "Enter"), (fl!("annulla"), "Esc")]),
        ),
    ]
}

pub fn view_shortcuts<Message: 'static>() -> Element<'static, Message> {
    let mut column = Column::new().spacing(form::SECTION_GAP);
    for (group, rows) in groups() {
        column = column.push(
            cosmic::widget::text(group)
                .font(typography::font(Weight::Bold))
                .class(Tone::Primary.text(Backdrop::Plain)),
        );
        let rows = rows.into_iter().map(|(label, keys)| {
            form::row(
                label,
                cosmic::widget::text(keys).class(ui::Tone::Secondary.text(Backdrop::Plain)),
            )
        });
        column = column.push(form::section(rows.collect()));
    }
    window_body(column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_and_the_welcome_line_show_the_version_in_cargo_toml() {
        let _lang = crate::localize::pin_en();
        let manifest = include_str!("../../../Cargo.toml");
        let version = manifest
            .lines()
            .find_map(|l| l.strip_prefix("version = \""))
            .and_then(|l| l.strip_suffix('"'))
            .expect("the workspace manifest names a version");
        assert_eq!(version_text(), format!("Version {version}"));
        let shown = format!("{:?}", info());
        assert!(
            shown.contains(&format!("version: Some(\"Version {version}\")")),
            "{shown}"
        );
    }

    #[test]
    fn the_shortcut_list_names_the_keys_the_routers_answer_to() {
        let _lang = crate::localize::pin_en();
        let all: Vec<(String, String)> = groups().into_iter().flat_map(|g| g.1).collect();
        let keys = |label: &str| {
            all.iter()
                .find(|(l, _)| l == label)
                .unwrap_or_else(|| panic!("no row {label}"))
                .1
                .clone()
        };
        assert_eq!(keys("Create New Project…"), "Ctrl + N");
        assert_eq!(keys("Keyboard Shortcuts"), "Ctrl + ?");
        assert_eq!(keys("Stop"), "Escape / Ctrl + .");
        assert_eq!(keys("Build Model"), "Ctrl + B");
        assert_eq!(keys("Send"), "Enter");
    }
}
