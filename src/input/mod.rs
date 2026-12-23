//! Manage keyboard/mouse-bindings while running `minus`.
//!
//! ## Writing Binding Descriptions
//! ### Defining Keybindings
//! The general syntax for defining keybindings is `[MODIFIER]-[MODIFIER]-[MODIFIER]-{SINGLE KEY}`
//!
//! `MODIFIER`s include or or more of the `Ctrl` `Alt` and `Shift` keys. They are writeen with
//! the shorthands `c`, `m` and `s` respectively.
//!
//! `SINGLE CHAR` includes any key on the keyboard which is not a modifier like `a`, `z`, `1`, `F1`
//! or `enter`. Each of these pieces are separated by a `-`.
//!
//! Here are some examples
//!
//! | Key Input    | Mean ing                                   |
//! |--------------|--------------------------------------------|
//! | `a`          | A literal `a`                              |
//! | `Z`          | A `Z`. Matched only when a caps lock is on |
//! | `c-q`        | `Ctrl+q`                                   |
//! | `enter`      | `ENTER` key                                |
//! | `c-m-pageup` | `Ctrl+Alt+PageUp`                          |
//! | `s-2`        | `Shift+2`                                  |
//! | `backspace`  | `Backspace` Key                            |
//! | `left`       | `Left Arrow` key                           |
//!
//! ### Defining Mouse Bindings
//!
//! The general syntax for defining keybindings is `[MODIFIER]-[MODIFIER]-[MODIFIER]-{MOUSE ACTION}`
//!
//! `MODIFIER`s include or or more of the `Ctrl` `Alt` and `Shift` keys which are pressed along
//! with the mouse action. They are writeen with the shorthands `c`, `m` and `s` respectively.
//!
//! `MOUSE ACTION` includes actions like pressing down the left mouse button or taking up the right
//! mouse button. It also includes scrolling up/down or pressing the middle click.
//!
//! Here are some examples
//!
//! | Key Input     | Mean ing                                   |
//! |---------------|--------------------------------------------|
//! | `left:up`     | Releasing the left mouse button            |
//! | `right:down`  | Pressing the right mouse button            |
//! | `c-mid:down`  | Middle click in pressed along with Ctrl key|
//! | `m-scroll:up` | Scrolled down while pressing the Alt key   |
//!
//! **NOTE:** Although minus's description parser can correctly parse almost all if not all the
//!   events that you can possibly register, not all of them are correctly registered by crossterm
//!   itself. For example minus corrctly parses `c-s-h` as  `ctrl+shift-h` but crossterm
//!   categorically recognizes it as `ctrl+h` when reading events from the terminal.

pub(crate) mod definitions;
pub(crate) mod hashed_event_register;

pub use crossterm::event as crossterm_event;
pub use definitions::{keydefs::parse_key_event, mousedefs::parse_mouse_event};

#[cfg(feature = "search")]
use crate::search::SearchMode;
use crate::{LineNumbers, PagerState};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent};
pub(crate) use hashed_event_register::HashedEventRegister;

pub type InputEventBoxed = Box<dyn Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static>;

/// Events handled by the `minus` pager.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[allow(clippy::module_name_repetitions)]
#[non_exhaustive]
pub enum InputEvent {
    /// `Ctrl+C` or `Q`, exits the application.
    Exit,
    /// The terminal was resized. Contains the new number of rows.
    UpdateTermArea(usize, usize),
    /// Scroll by this many display rows, up when negative.
    ///
    /// This needs no knowledge of how many rows the text has, so it works while minus is still
    /// reading a huge text.
    Scroll(isize),
    /// Show the line with this number (counted from 0) at the top. Needs no scan.
    GoToLine(usize),
    /// Show the end of the text. Needs no scan.
    GoToEnd,
    /// `Ctrl+L`, inverts the line number display. Contains the new value.
    UpdateLineNumber(LineNumbers),
    /// A number key has been pressed. This inner value is stored as a `char`.
    /// The input loop will append this number to its `count` string variable
    Number(char),
    /// Restore the original prompt
    RestorePrompt,
    /// Whether to allow Horizontal scrolling
    HorizontalScroll(bool),
    /// Sets the left mark of Horizontal scrolling
    ///
    /// Sent by keys like `l`, `h`, `right`, `left` etc.
    UpdateLeftMark(usize),
    /// Start a mouse selection at the given screen coordinates.
    StartSelection { x: u16, y: u16 },
    /// Update the current mouse selection to the given screen coordinates.
    UpdateSelection { x: u16, y: u16 },
    /// Clear the current mouse selection.
    ClearSelection,
    /// Copy the current selection.
    #[cfg(feature = "clipboard")]
    CopySelection,
    /// Tells the event hadler to not do anything for this event
    ///
    /// This is extremely useful when you want to execute arbitrary code on events without
    /// necessarily asking the event handler to do anything special for this event. See [Custom
    /// Actions on User Events](./index.html#custom-actions-on-user-events).
    Ignore,
    /// `/`, Searching for certain pattern of text
    #[cfg(feature = "search")]
    Search(SearchMode),
    #[cfg(feature = "search")]
    GoToMatch(isize),
    /// Control follow mode.
    ///
    /// When set to true, minus ensures that the user's screen always follows the end part of the
    /// output. By default it is turned off.
    ///
    /// This is similar to [`Pager::follow_output`](crate::pager::Pager::follow_output) except that
    /// this is used to control it from the user's side.
    FollowOutput(bool),
    /// Show help message in the prompt area.
    ShowHelp,
}

/// The number of rows the user typed before a movement key, 1 if none
fn count(ps: &PagerState) -> isize {
    rows(ps.prefix_num.parse::<usize>().unwrap_or(1))
}

fn rows(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

/// Insert the default set of actions into the [`HashedEventRegister`]
#[allow(clippy::too_many_lines)]
pub(crate) fn generate_default_bindings(map: &mut HashedEventRegister) {
    map.map_keys(&["q", "c-c"], "quit", |_, _| InputEvent::Exit);

    map.map_keys(&["up", "k"], "scroll up", |_, ps| {
        InputEvent::Scroll(-count(ps))
    });
    map.map_keys(&["down", "j"], "scroll down", |_, ps| {
        InputEvent::Scroll(count(ps))
    });
    map.map_keys(&["c-f"], "toggle follow", |_, ps| {
        InputEvent::FollowOutput(!ps.follow_output)
    });
    map.map_keys(&["enter"], "scroll lines", |_, ps| {
        if ps.message.is_some() {
            InputEvent::RestorePrompt
        } else {
            InputEvent::Scroll(count(ps))
        }
    });
    map.map_keys(&["u", "c-u"], "half-page up", |_, ps| {
        InputEvent::Scroll(-rows(ps.content_rows() / 2))
    });
    map.map_keys(&["d", "c-d"], "half-page down", |_, ps| {
        InputEvent::Scroll(rows(ps.content_rows() / 2))
    });
    map.map_keys(&["g", "home"], "top", |_, _| InputEvent::GoToLine(0));

    map.map_keys(&["s-g", "G"], "bottom", |_, ps| {
        // Line numbering starts from 1 while lines are counted from 0. Without a number, go
        // to the bottom. A line that does not exist also ends up there.
        ps.prefix_num
            .parse::<usize>()
            .map_or(InputEvent::GoToEnd, |n| {
                InputEvent::GoToLine(n.saturating_sub(1))
            })
    });
    map.map_keys(&["pageup"], "page up", |_, ps| {
        InputEvent::Scroll(-rows(ps.content_rows()))
    });
    map.map_keys(&["pagedown", "space"], "page down", |_, ps| {
        InputEvent::Scroll(rows(ps.content_rows()))
    });
    map.map_keys(&["c-l"], "toggle line numbers", |_, ps| {
        InputEvent::UpdateLineNumber(!ps.line_numbers)
    });
    map.map_keys(&["end"], "bottom", |_, _| InputEvent::GoToEnd);

    map.map_keys(&["s-m"], "help", |_, _| InputEvent::ShowHelp);

    #[cfg(feature = "search")]
    {
        map.map_keys(&["/"], "search forward", |_, _| {
            InputEvent::Search(SearchMode::Forward)
        });
        map.map_keys(&["?"], "search backward", |_, _| {
            InputEvent::Search(SearchMode::Reverse)
        });
        map.map_keys(&["n"], "next match", |_, ps| {
            let position = ps.prefix_num.parse::<isize>().unwrap_or(1);

            if ps.search_state.search_mode == SearchMode::Forward {
                InputEvent::GoToMatch(position)
            } else if ps.search_state.search_mode == SearchMode::Reverse {
                InputEvent::GoToMatch(-position)
            } else {
                InputEvent::Ignore
            }
        });
        map.map_keys(&["p", "s-n"], "previous match", |_, ps| {
            let position = ps.prefix_num.parse::<isize>().unwrap_or(1);

            if ps.search_state.search_mode == SearchMode::Forward {
                InputEvent::GoToMatch(-position)
            } else if ps.search_state.search_mode == SearchMode::Reverse {
                InputEvent::GoToMatch(position)
            } else {
                InputEvent::Ignore
            }
        });
    }

    map.map_mouse(&["scroll:up"], |_, _| InputEvent::Scroll(-5));
    map.map_mouse(&["scroll:down"], |_, _| InputEvent::Scroll(5));
    map.map_mouse(&["left:down"], |ev, _| {
        let Event::Mouse(MouseEvent { column, row, .. }) = ev else {
            unreachable!();
        };
        InputEvent::StartSelection { x: column, y: row }
    });
    map.map_mouse(&["left:drag"], |ev, _| {
        let Event::Mouse(MouseEvent { column, row, .. }) = ev else {
            unreachable!();
        };
        InputEvent::UpdateSelection { x: column, y: row }
    });

    #[cfg(feature = "clipboard")]
    {
        map.map_mouse(&["left:up"], |_, _| InputEvent::CopySelection);
        map.map_keys(&["y"], "copy selection", |_, _| InputEvent::CopySelection);
    }

    map.map_keys(&["c-s-h", "c-h"], "toggle line wrap", |_, ps| {
        InputEvent::HorizontalScroll(!ps.screen.line_wrapping)
    });
    map.map_keys(&["h", "left"], "scroll left", |_, ps| {
        let position = ps.prefix_num.parse::<usize>().unwrap_or(1);
        InputEvent::UpdateLeftMark(ps.left_mark.saturating_sub(position))
    });
    map.map_keys(&["l", "right"], "scroll right", |_, ps| {
        let position = ps.prefix_num.parse::<usize>().unwrap_or(1);
        InputEvent::UpdateLeftMark(ps.left_mark.saturating_add(position))
    });
    // TODO: Add keybindings for left right scrolling

    map.map_resize(|ev, _| {
        let Event::Resize(cols, rows) = ev else {
            unreachable!();
        };
        InputEvent::UpdateTermArea(cols as usize, rows as usize)
    });

    map.map_wild_event(|ev, _| {
        if let Event::Key(KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::NONE,
            ..
        }) = ev
        {
            if c.is_ascii_digit() {
                InputEvent::Number(c)
            } else {
                InputEvent::Ignore
            }
        } else {
            InputEvent::Ignore
        }
    });
}

#[cfg(test)]
mod tests;
