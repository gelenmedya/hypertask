//! The window's actions as data: one list says what each is called, what key reaches it and where it makes sense. The
//! command palette lists them from here, and the rail's tooltips take their shortcut text from the same place, so a
//! key shown anywhere is the key that works. A later page adds its commands here and the palette has them.

use crate::app::Page;
use crate::text;

/// What an action of the window is, apart from how it is carried out (`TaskManager::run_command`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Go to a page.
    Page(Page),
    /// Hold the numbers still, or let them move again.
    TogglePause,
    ToggleRail,
    /// The Processes page's inspector drawer.
    ToggleDetails,
    ToggleBaseline,
    /// The search box of the page.
    FocusSearch,
    RunAsAdmin,
    OpenServicesConsole,
}

/// What the commands depend on: where the window is and what state it is in.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub page: Page,
    pub paused: bool,
    pub rail_collapsed: bool,
    pub details_open: bool,
    /// None until there is a snapshot to capture.
    pub baseline: Option<bool>,
    pub elevated: bool,
}

/// Every command, in the order the palette lists them when nothing has been typed.
pub fn all() -> Vec<Command> {
    let mut v: Vec<Command> = Page::ALL.iter().map(|p| Command::Page(*p)).collect();
    v.extend([
        Command::TogglePause,
        Command::ToggleDetails,
        Command::ToggleBaseline,
        Command::FocusSearch,
        Command::ToggleRail,
        Command::OpenServicesConsole,
        Command::RunAsAdmin,
    ]);
    v
}

/// The key of a page, as the rail's tooltip and the palette show it: Ctrl and its place in the rail.
pub fn page_shortcut(page: Page) -> Option<String> {
    Page::ALL.iter().position(|p| *p == page).map(|i| format!("Ctrl+{}", i + 1))
}

impl Command {
    pub fn title(self, c: &Context) -> String {
        match self {
            Command::Page(p) => p.label().to_string(),
            Command::TogglePause if c.paused => text::resume_numbers().into(),
            Command::TogglePause => text::pause_numbers().into(),
            Command::ToggleRail if c.rail_collapsed => text::expand_rail().into(),
            Command::ToggleRail => text::collapse_rail().into(),
            Command::ToggleDetails if c.details_open => text::hide_details().into(),
            Command::ToggleDetails => text::show_details().into(),
            Command::ToggleBaseline if c.baseline == Some(true) => text::clear_baseline().into(),
            Command::ToggleBaseline => text::capture_baseline().into(),
            Command::FocusSearch => text::search_this_page().into(),
            Command::RunAsAdmin => text::run_as_admin().into(),
            Command::OpenServicesConsole => text::open_services().into(),
        }
    }

    /// The key that does the same, where there is one.
    pub fn shortcut(self) -> Option<String> {
        match self {
            Command::Page(p) => page_shortcut(p),
            Command::TogglePause => Some(text::hold_ctrl().into()),
            Command::ToggleDetails => Some("Enter".into()),
            Command::FocusSearch => Some("Ctrl+F".into()),
            _ => None,
        }
    }

    /// Whether it makes sense in the window as it is: a command that would do nothing is not offered.
    pub fn available(self, c: &Context) -> bool {
        match self {
            Command::Page(_) | Command::TogglePause | Command::ToggleRail | Command::OpenServicesConsole => true,
            Command::ToggleDetails => c.page == Page::Processes,
            Command::ToggleBaseline => c.page == Page::Processes && c.baseline.is_some(),
            Command::FocusSearch => matches!(c.page, Page::Processes | Page::Services | Page::Startup | Page::Connections),
            Command::RunAsAdmin => !c.elevated,
        }
    }

    /// Extra words that find it besides its title.
    pub fn aliases(self) -> &'static str {
        match self {
            Command::TogglePause => "freeze hold stop resume",
            Command::ToggleRail => "sidebar navigation rail",
            Command::ToggleDetails => "inspector drawer panel",
            Command::ToggleBaseline => "baseline compare snapshot changes growth",
            Command::FocusSearch => "find filter",
            Command::RunAsAdmin => "elevate uac",
            Command::OpenServicesConsole => "services.msc console",
            Command::Page(_) => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        Context {
            page: Page::Processes, paused: false, rail_collapsed: false, details_open: false,
            baseline: None, elevated: false,
        }
    }

    #[test]
    fn baseline_command_requires_a_process_sample_and_offers_clear_after_capture() {
        let cmd = Command::ToggleBaseline;
        let mut c = ctx();
        assert!(all().contains(&cmd));
        assert!(!cmd.available(&c));
        c.baseline = Some(false);
        assert!(cmd.available(&c));
        assert_eq!(cmd.title(&c), text::capture_baseline());
        c.baseline = Some(true);
        assert_eq!(cmd.title(&c), text::clear_baseline());
        c.page = Page::Services;
        assert!(!cmd.available(&c));
    }

    #[test]
    fn every_page_has_a_command_and_a_key_in_rail_order() {
        let cmds = all();
        for (i, page) in Page::ALL.iter().enumerate() {
            assert!(cmds.contains(&Command::Page(*page)));
            assert_eq!(page_shortcut(*page), Some(format!("Ctrl+{}", i + 1)));
        }
    }

    #[test]
    fn a_command_that_would_do_nothing_is_not_offered() {
        let mut c = ctx();
        assert!(Command::RunAsAdmin.available(&c));
        c.elevated = true;
        assert!(!Command::RunAsAdmin.available(&c));
        c.page = Page::Performance;
        assert!(!Command::ToggleDetails.available(&c), "the drawer is the Processes page's");
        assert!(!Command::FocusSearch.available(&c), "Performance has no search box");
        c.page = Page::Services;
        assert!(Command::FocusSearch.available(&c));
    }

    #[test]
    fn a_toggle_names_what_it_will_do() {
        let mut c = ctx();
        let before = Command::TogglePause.title(&c);
        c.paused = true;
        assert_ne!(before, Command::TogglePause.title(&c));
        let before = Command::ToggleRail.title(&c);
        c.rail_collapsed = true;
        assert_ne!(before, Command::ToggleRail.title(&c));
    }

    #[test]
    fn no_command_is_listed_twice() {
        let cmds = all();
        for (i, a) in cmds.iter().enumerate() {
            assert!(!cmds[i + 1..].contains(a));
        }
    }
}
