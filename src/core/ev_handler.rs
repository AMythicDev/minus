//! Provides the [`handle_event`] function

use std::convert::TryInto;
use std::io::Write;
use std::sync::{Arc, atomic::AtomicBool};

#[cfg(feature = "search")]
use parking_lot::{Condvar, Mutex};

use super::CommandQueue;
use super::commands::{Command, IoCommand};
use super::utils::display;
use crate::{ExitStrategy, minus_core::commands::InputType};
#[cfg(feature = "search")]
use crate::search;
use crate::{PagerState, error::MinusError, hooks::Hook, input::InputEvent};

/// Respond based on the type of command
///
/// It will match the type of event received and based on that, it can take actions like:-
/// - Mutating fields of [`PagerState`]
/// - Handle cleanup and exits
/// - Call search related functions
#[cfg_attr(not(feature = "search"), allow(unused_mut))]
#[allow(clippy::too_many_lines)]
pub fn handle_event(
    ev: Command,
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
    is_exited: &Arc<AtomicBool>,
) {
    match ev {
        Command::SetDataSource(source) => {
            if let Some(hs) = &mut p.help_state {
                // The help screen owns the data source while it is active; remember the new
                // source so it takes effect when help exits
                hs.data_source = source;
                return;
            }
            p.data_source = source;
            p.view = crate::ViewCursor::TOP;
            p.begin_rescan();
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::Exit) => {
            if p.help_state.is_some() {
                p.exit_help();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return;
            }
            p.run_hooks(Hook::PrePagerExit);
            p.exit();
            is_exited.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Command::UserInput(InputEvent::Scroll(by)) => {
            let (moved, at_end) = p.scroll_view(by);
            if at_end {
                p.run_hooks(Hook::EofReached);
            }
            command_queue.push_back(Command::Io(IoCommand::ScrollDraw(moved)));
        }
        Command::UserInput(ev @ (InputEvent::GoToLine(_) | InputEvent::GoToEnd)) => {
            let at_end = match ev {
                InputEvent::GoToLine(line) => p.go_to_line(line),
                _ => p.go_to_end(),
            };
            if at_end {
                p.run_hooks(Hook::EofReached);
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateLeftMark(lm)) if !p.screen.line_wrapping => {
            let padding = p.line_number_padding();
            let max_scrollable = p.screen.get_max_line_length().saturating_add(padding);
            if lm.saturating_add(p.cols) > max_scrollable && lm > p.left_mark {
                return;
            }
            p.left_mark = lm;
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::StartSelection { x, y }) => {
            #[cfg(feature = "search")]
            if p.search_state.search_term.is_some() {
                return;
            }

            if let Some(selection) = p.selection_from_coordinates(x, y) {
                p.selection_anchor = Some(selection);
                p.selection = Some(selection);
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::UpdateSelection { x, y }) => {
            #[cfg(feature = "search")]
            if p.search_state.search_term.is_some() {
                return;
            }

            if p.selection_anchor.is_none() {
                return;
            }

            let (scroll, selection_y) = p.drag_scroll(usize::from(y));
            let scrolled = scroll != 0 && p.scroll_view(scroll).0 != 0;

            #[allow(clippy::cast_possible_truncation)]
            let selection = p
                .selection_from_coordinates(x, selection_y as u16)
                .filter(|selection| p.selection != Some(*selection));
            if selection.is_some() {
                p.selection = selection;
            }

            if scrolled || selection.is_some() {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::ClearSelection) => {
            if p.selection.is_some() || p.selection_anchor.is_some() {
                p.clear_selection();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }

        #[cfg(feature = "clipboard")]
        Command::UserInput(InputEvent::CopySelection) => {
            if let Some(text) = p.extract_selection()
                && let Ok(mut clipboard) = arboard::Clipboard::new()
            {
                let _ = clipboard.set_text(text);
            }
            if p.selection.is_some() || p.selection_anchor.is_some() {
                p.clear_selection();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::RestorePrompt) => {
            if p.help_state.is_some() {
                p.exit_help();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return;
            }
            // Set the message to None and new messages to false as all messages have been shown
            p.message = None;
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::UserInput(InputEvent::ShowHelp) => {
            if p.help_state.is_some() {
                p.exit_help();
            } else {
                p.show_help();
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateTermArea(c, r)) => {
            p.rows = r;
            p.cols = c;
            p.begin_rescan();
            // Readjust the text wrapping for the new number of columns
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateLineNumber(l)) => {
            p.line_numbers = l;
            p.begin_rescan();
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::Number(n)) => {
            p.prefix_num.push(n);
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::Search(m)) => {
            p.search_mode = m;
            p.search_state.search_mode = m;
            command_queue.push_back(Command::Io(IoCommand::FetchSearchQuery));
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::GoToMatch(n)) if p.search_state.search_term.is_some() => {
            // A negative `n` goes backwards
            if let Some(at_end) = p.jump_to_nth_match(n.unsigned_abs(), n > 0) {
                if at_end {
                    p.run_hooks(Hook::EofReached);
                }
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
            }
        }

        Command::UserInput(InputEvent::HorizontalScroll(val)) => {
            p.screen.line_wrapping = val;
            p.begin_rescan();
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }

        Command::SetPrompt(ref text) | Command::SendMessage(ref text) => {
            if let Command::SetPrompt(_) = ev {
                p.prompt = text.clone();
            } else {
                p.message = Some(text.clone());
            }
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::SetLineNumbers(ln) => {
            p.line_numbers = ln;
            p.begin_rescan();
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::SetFrozenLines(n) => {
            p.frozen_lines = n;
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::SetExitStrategy(es) => {
            p.hooks.remove_callback(Hook::PostPagerExit, 1);
            if es == ExitStrategy::ProcessQuit {
                p.hooks.add_callback(
                    Hook::PostPagerExit,
                    1,
                    Box::new(|_| {
                        std::process::exit(1);
                    }),
                );
            } else {
                p.hooks
                    .add_callback(Hook::PostPagerExit, 1, Box::new(|_| {}));
            }
        }
        Command::LineWrapping(lw) => {
            p.screen.line_wrapping = lw;
            p.begin_rescan();
        }
        #[cfg(feature = "static_output")]
        Command::SetRunNoOverflow(val) => p.run_no_overflow = val,
        #[cfg(feature = "search")]
        Command::SetIncrementalSearchCondition(cb) => {
            p.search_state.incremental_search_condition = cb;
        }
        Command::AddExitCallback(cb) => p.exit_callbacks.push(cb),
        Command::AddHook(hook, id, cb) => p.hooks.add_callback(hook, id, cb),
        Command::RemoveHook(hook, id) => {
            p.hooks.remove_callback(hook, id);
        }
        Command::ShowPrompt(show) => p.show_prompt = show,
        Command::SetOutputSink(sink) => {
            #[cfg(not(test))]
            if sink.is_tty()
                && let Ok(size) = crossterm::terminal::size()
            {
                p.cols = size.0 as usize;
                p.rows = size.1 as usize;
                p.begin_rescan();
            }
            *p.output_sink.lock() = sink;
        }
        Command::FollowOutput(follow_output)
        | Command::UserInput(InputEvent::FollowOutput(follow_output)) => {
            p.follow_output = follow_output;
            if follow_output {
                p.go_to_end();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::AddInputBinding(et, help, cb) => match et {
            InputType::KeyMouse(desc) => p.input_register.map_km_parsed(desc, help, cb),
            InputType::Resize => p.input_register.map_resize(cb),
            InputType::Wild => p.input_register.map_wild_event(cb),
            InputType::AllKeys | InputType::AllMouses => unreachable!(),
        },
        Command::RemoveInputBinding(et) => match et {
            InputType::KeyMouse(desc) => p.input_register.clear_km_parsed(&desc),
            InputType::AllKeys => p.input_register.clear_all_keys(),
            InputType::AllMouses => p.input_register.clear_all_mouse(),
            InputType::Resize => p.input_register.clear_resize(),
            InputType::Wild => p.input_register.clear_wild_event(),
        },
        Command::UserInput(_) => {}
        Command::Io(_) => unreachable!(),
    }
}

#[cfg_attr(
    not(feature = "search"),
    allow(unused_variables),
    allow(clippy::needless_pass_by_ref_mut)
)]
pub fn handle_io_command(
    internal_command: IoCommand,
    out: &mut impl Write,
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
    #[cfg(feature = "search")] user_input_active: &Arc<(Mutex<bool>, Condvar)>,
) -> Result<(), MinusError> {
    if p.running.lock().is_uninitialized() {
        return Ok(());
    }
    match internal_command {
        IoCommand::RedrawPrompt => {
            display::write_prompt(out, &p.displayed_prompt, p.rows.try_into().unwrap())?;
        }
        IoCommand::RedrawDisplay => {
            display::draw_full(&mut *out, p)?;
        }
        IoCommand::ScrollDraw(moved) => {
            display::draw_scroll(out, p, moved)?;
        }
        #[cfg(feature = "search")]
        IoCommand::FetchSearchQuery => {
            // Pause the main user input thread, read search query and then restart the main input thread
            let (lock, cvar) = (&user_input_active.0, &user_input_active.1);
            let mut active = lock.lock();
            *active = false;
            drop(active);
            cvar.notify_one();
            let search_result = search::fetch_input(&mut *out, p)?;
            let mut active = lock.lock();
            *active = true;
            drop(active);
            cvar.notify_one();

            apply_search_query(search_result, p, command_queue);
        }
    }
    Ok(())
}

/// Apply a search query read by [`search::fetch_input`] to the pager state
///
/// Compiles the query, finds its matches and moves the view to the current match.
#[cfg(feature = "search")]
fn apply_search_query(
    search_result: search::FetchInputResult,
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
) {
    // If we only have compiled regex cached, use that otherwise compile the original
    // string query if its not empty
    p.search_state.search_term = if search_result.compiled_regex.is_some() {
        search_result.compiled_regex
    } else if !search_result.string.is_empty() {
        let compiled_regex = regex::Regex::new(&search_result.string).ok();
        if compiled_regex.is_none() {
            command_queue.push_back(Command::SendMessage(
                "Invalid regular expression. Press Enter".to_string(),
            ));
            return;
        }
        compiled_regex
    } else {
        command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        return;
    };

    // The scan moves the view to the first match, as soon as it finds one. Until then the
    // prompt says it is looking, and the search prompt that was just closed left it blank.
    p.begin_search_rescan();
    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
}

#[cfg(test)]
mod tests {
    use super::super::commands::{Command, IoCommand};
    /// Like [`super::handle_event`], then lets the rescan it may have started run to its end
    fn handle_event(
        ev: Command,
        p: &mut PagerState,
        command_queue: &mut CommandQueue,
        is_exited: &Arc<AtomicBool>,
    ) {
        super::handle_event(ev, p, command_queue, is_exited);
        p.finish_scan();
    }
    use crate::{PagerState, input::InputEvent, minus_core::CommandQueue, source::InMemorySource};
    use std::fmt::Write;
    use std::sync::{Arc, atomic::AtomicBool};

    const TEST_STR: &str = "This is some sample text";

    // Tests for event emitting functions of Pager
    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn set_data_source() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetDataSource(Box::new(InMemorySource::from(TEST_STR)));
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.all_rows(), vec![TEST_STR.to_string()]);
    }

    #[test]
    fn appended_lines_are_served_from_source() {
        let mut ps = PagerState::new().unwrap();
        let source = InMemorySource::new();
        source.append(&format!("{TEST_STR}\n"));
        source.append(TEST_STR);
        ps.data_source = Box::new(source);
        ps.reformat_display();

        assert_eq!(
            ps.all_rows(),
            vec![TEST_STR.to_string(), TEST_STR.to_string()]
        );
    }

    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn set_prompt() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetPrompt(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.prompt, TEST_STR.to_string());
    }

    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn send_message() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SendMessage(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.message.unwrap(), TEST_STR.to_string());
    }

    #[test]
    fn show_help() {
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(InMemorySource::from("original text\n"));
        ps.reformat_display();
        ps.set_mark(0);

        let ev = Command::UserInput(InputEvent::ShowHelp);
        let mut command_queue = CommandQueue::new_zero();

        // Showing help sets the screen to the formatted help table
        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.help_state.is_some());
        assert!(
            ps.all_rows()
                .iter()
                .any(|row| row.contains("COMMAND SUMMARY"))
        );
        assert!(ps.prompt.contains("HELP"));

        // Pressing help again toggles it off and restores original text
        let ev2 = Command::UserInput(InputEvent::ShowHelp);
        handle_event(
            ev2,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.help_state.is_none());
        assert_eq!(ps.all_rows(), vec!["original text".to_string()]);

        // Showing help then exiting with Exit returns to pager
        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.help_state.is_some());
        let is_exited = Arc::new(AtomicBool::new(false));
        handle_event(
            Command::UserInput(InputEvent::Exit),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.help_state.is_none());
        assert!(!is_exited.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(ps.all_rows(), vec!["original text".to_string()]);
    }

    #[test]
    #[cfg(feature = "static_output")]
    fn set_run_no_overflow() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetRunNoOverflow(false);
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(!ps.run_no_overflow);
    }

    #[test]
    fn add_exit_callback() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::AddExitCallback(Box::new(|| println!("Hello World")));
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.exit_callbacks.len(), 1);
    }

    #[test]
    fn update_selection_scrolls_up_at_top_edge() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.data_source = Box::new((0..10).fold(InMemorySource::new(), |mut s, idx| {
            let _ = writeln!(s, "line {idx}");
            s
        }));
        ps.reformat_display();
        ps.set_mark(3);
        ps.selection_anchor = Some(ps.sel(3, 0));
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 0 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.mark(), 2);
        assert_eq!(ps.selection, Some(ps.sel(2, 0)));
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_scrolls_down_at_bottom_edge() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.data_source = Box::new((0..10).fold(InMemorySource::new(), |mut s, idx| {
            let _ = writeln!(s, "line {idx}");
            s
        }));
        ps.reformat_display();
        ps.set_mark(3);
        ps.selection_anchor = Some(ps.sel(3, 0));
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 4 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.mark(), 4);
        assert_eq!(ps.selection, Some(ps.sel(7, 0)));
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_clamps_scroll_at_bottom_bound() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.data_source = Box::new((0..6).fold(InMemorySource::new(), |mut s, idx| {
            let _ = writeln!(s, "line {idx}");
            s
        }));
        ps.reformat_display();
        ps.set_mark(2);
        ps.selection_anchor = Some(ps.sel(2, 0));
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 10 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.mark(), 2);
        assert_eq!(ps.selection, Some(ps.sel(5, 0)));
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_respects_frozen_header() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.data_source = Box::new((0..10).fold(
            crate::source::InMemorySource::new(),
            |mut text, i| {
                let _ = writeln!(text, "line {i}");
                text
            },
        ));
        ps.reformat_display();
        ps.frozen_lines = 2;
        ps.set_mark(3);
        ps.selection_anchor = Some(ps.sel(3, 0));
        ps.selection = ps.selection_anchor;
        let mut queue = CommandQueue::new_zero();
        let send = |ps: &mut PagerState, queue: &mut CommandQueue, y| {
            handle_event(
                Command::UserInput(InputEvent::UpdateSelection { x: 0, y }),
                ps,
                queue,
                &Arc::new(AtomicBool::new(false)),
            );
        };

        // Moving inside the frozen header selects the header row without scrolling.
        send(&mut ps, &mut queue, 0);
        assert_eq!(ps.mark(), 3);
        assert_eq!(ps.selection, Some(ps.sel(0, 0)));
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        send(&mut ps, &mut queue, 1);
        assert_eq!(ps.mark(), 3);
        assert_eq!(ps.selection, Some(ps.sel(1, 0)));
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        // The top content row scrolls up, clamped to the frozen header.
        send(&mut ps, &mut queue, 2);
        assert_eq!(ps.mark(), 2);
        assert_eq!(ps.selection, Some(ps.sel(2, 0)));
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        // The bottom content edge scrolls down and selects the last visible row.
        send(&mut ps, &mut queue, 4);
        assert_eq!(ps.mark(), 3);
        assert_eq!(ps.selection, Some(ps.sel(4, 0)));
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn move_to_next_match_respects_frozen_layout() {
        use crate::ViewCursor;

        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.data_source = Box::new((0..10).fold(
            crate::source::InMemorySource::new(),
            |mut text, i| {
                let _ = writeln!(text, "line {i}");
                text
            },
        ));
        ps.reformat_display();
        ps.frozen_lines = 2;
        ps.search_state.search_term = Some(regex::Regex::new("line.*").unwrap());
        ps.search_state.search_idx = [4, 9]
            .into_iter()
            .map(|line| ViewCursor { line, row: 0 })
            .collect();
        let mut queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::GoToMatch(2)),
            &mut ps,
            &mut queue,
            &Arc::new(AtomicBool::new(false)),
        );

        // Line 9 is beyond the last view of the frozen layout (2 content rows), so the page
        // that ends the text is shown instead
        assert_eq!(ps.view, ps.last_view());
        assert_eq!(ps.view.line, 8);
        assert_eq!(
            ps.search_state.current_match,
            Some(ViewCursor { line: 9, row: 0 })
        );
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawPrompt))
        );
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn copy_selection_clears_selection_and_redraws() {
        let mut ps = PagerState::new().unwrap();
        ps.selection = Some(ps.sel(0, 0));
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::CopySelection),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.selection, None);
        assert_eq!(ps.selection_anchor, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn search_query_moves_to_first_match() {
        use crate::search::FetchInputResult;

        let mut ps = PagerState::new().unwrap();
        let mut command_queue = CommandQueue::new_zero();
        handle_event(
            Command::SetDataSource(Box::new(InMemorySource::from("alpha\nbeta\ngamma\n"))),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        command_queue = CommandQueue::new_zero();

        super::apply_search_query(
            FetchInputResult {
                string: "gamma".to_string(),
                compiled_regex: None,
            },
            &mut ps,
            &mut command_queue,
        );
        // The prompt line is blank after the search prompt closed: draw the indicator at once
        assert!(command_queue.contains(&Command::Io(IoCommand::RedrawPrompt)));
        assert!(
            ps.displayed_prompt.contains("searching"),
            "{}",
            ps.displayed_prompt
        );
        ps.finish_scan_with(&mut command_queue);

        assert_eq!(ps.mark(), 2);
        assert!(command_queue.contains(&Command::Io(IoCommand::RedrawDisplay)));
    }

    #[test]
    #[cfg(feature = "search")]
    fn search_query_without_match_does_not_panic() {
        use crate::search::FetchInputResult;

        let mut ps = PagerState::new().unwrap();
        let mut command_queue = CommandQueue::new_zero();
        handle_event(
            Command::SetDataSource(Box::new(InMemorySource::from("alpha\nbeta\ngamma\n"))),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        command_queue = CommandQueue::new_zero();
        ps.set_mark(1);

        super::apply_search_query(
            FetchInputResult {
                string: "delta".to_string(),
                compiled_regex: None,
            },
            &mut ps,
            &mut command_queue,
        );
        ps.finish_scan_with(&mut command_queue);

        assert_eq!(ps.search_state.search_idx, []);
        assert_eq!(ps.mark(), 1);
        assert!(command_queue.contains(&Command::SendMessage("Pattern not found".to_string())));
    }
}
