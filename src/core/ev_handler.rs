//! Provides the [`handle_event`] function

use std::convert::TryInto;
use std::io::Write;
use std::sync::{Arc, atomic::AtomicBool};

#[cfg(feature = "search")]
use parking_lot::{Condvar, Mutex};

use super::CommandQueue;
use super::commands::{Command, IoCommand};
use super::utils::display::{self, AppendStyle};
use crate::ExitStrategy;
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
// TODO: Remove it in next major release
#[allow(deprecated)]
pub fn handle_event(
    ev: Command,
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
    is_exited: &Arc<AtomicBool>,
) {
    match ev {
        Command::SetData(text) => {
            if let Some(ref mut hs) = p.help_state {
                hs.screen.orig_text = text;
                hs.screen.line_count = hs.screen.orig_text.lines().count();
                return;
            }
            p.screen.orig_text = text;
            p.screen.line_count = p.screen.orig_text.lines().count();
            p.reformat_display();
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
        Command::UserInput(InputEvent::UpdateUpperMark(um)) => {
            command_queue.push_back(Command::Io(IoCommand::SetUpperMark(um)));
        }
        Command::UserInput(InputEvent::UpdateLeftMark(lm)) if !p.screen.line_wrapping => {
            let padding = if p.line_numbers.is_on() {
                crate::minus_core::utils::digits(p.screen.line_count())
                    + crate::LineNumbers::EXTRA_PADDING
                    + 2
            } else {
                0
            };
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

            let frozen = p.frozen_rows();
            let content_rows = p.content_rows();
            let max_upper_mark = p.max_upper_mark();
            let mut should_redraw = false;
            let mut selection_y = usize::from(y);

            if content_rows > 0 && selection_y == frozen {
                let next_upper_mark = p.upper_mark.saturating_sub(1).max(frozen);
                if next_upper_mark != p.upper_mark {
                    p.upper_mark = next_upper_mark;
                    should_redraw = true;
                }
                selection_y = frozen;
            } else if content_rows > 0 && selection_y >= frozen.saturating_add(content_rows) {
                let next_upper_mark = p.upper_mark.saturating_add(1).min(max_upper_mark);
                if next_upper_mark != p.upper_mark {
                    p.upper_mark = next_upper_mark;
                    should_redraw = true;
                }
                selection_y = frozen.saturating_add(content_rows).saturating_sub(1);
            }

            #[allow(clippy::cast_possible_truncation)]
            if let Some(selection) = p.selection_from_coordinates(x, selection_y as u16)
                && p.selection != Some(selection)
            {
                p.selection = Some(selection);
                should_redraw = true;
            }

            if should_redraw {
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
            p.reformat_display();
            // Readjust the text wrapping for the new number of columns
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateLineNumber(l)) => {
            p.line_numbers = l;
            p.reformat_display();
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
            p.search_state.search_mark = 0;
            command_queue.push_back(Command::Io(IoCommand::FetchSearchQuery));
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::NextMatch | InputEvent::MoveToNextMatch(1))
            if p.search_state.search_term.is_some() =>
        {
            // Move to next search match after the current upper_mark
            let position_of_next_match =
                search::next_nth_match(&p.search_state.search_idx, p.upper_mark, 1);
            if let Some(pnm) = position_of_next_match {
                p.search_state.search_mark = pnm;
                let upper_mark = *p
                    .search_state
                    .search_idx
                    .iter()
                    .nth(p.search_state.search_mark)
                    .unwrap();
                command_queue.push_back(Command::Io(IoCommand::SetUpperMark(upper_mark)));
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
            }
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::PrevMatch | InputEvent::MoveToPrevMatch(1))
            if p.search_state.search_term.is_some() =>
        {
            // If no matches, return immediately
            if p.search_state.search_idx.is_empty() {
                return;
            }
            // Decrement the s_mark and get the preceding index
            p.search_state.search_mark = p.search_state.search_mark.saturating_sub(1);
            if let Some(y) = p
                .search_state
                .search_idx
                .iter()
                .nth(p.search_state.search_mark)
            {
                // If the index is less than or equal to the upper_mark, then set y to the new upper_mark
                if *y < p.upper_mark {
                    command_queue.push_back(Command::UserInput(InputEvent::UpdateUpperMark(*y)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::MoveToNextMatch(n))
            if p.search_state.search_term.is_some() =>
        {
            // Move to next nth search match after the current upper_mark
            let position_of_next_match =
                search::next_nth_match(&p.search_state.search_idx, p.upper_mark, n);
            if let Some(pnm) = position_of_next_match {
                p.search_state.search_mark = pnm;
                let mut upper_mark = *p
                    .search_state
                    .search_idx
                    .iter()
                    .nth(p.search_state.search_mark)
                    .unwrap();

                // Ensure there is enough text available after location corresponding to
                // position_of_next_match so that we can display a pagefull of data. If not,
                // reduce it so that a pagefull of text can be accommodated.
                let max_upper = p.max_upper_mark();
                while upper_mark > max_upper && p.search_state.search_mark > 0 {
                    p.search_state.search_mark -= 1;
                    upper_mark = *p
                        .search_state
                        .search_idx
                        .iter()
                        .nth(p.search_state.search_mark)
                        .unwrap();
                }
                command_queue
                    .push_back(Command::UserInput(InputEvent::UpdateUpperMark(upper_mark)));
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
            }
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::MoveToPrevMatch(n))
            if p.search_state.search_term.is_some() =>
        {
            // If no matches, return immediately
            if p.search_state.search_idx.is_empty() {
                return;
            }
            // Decrement the s_mark and get the preceding index
            p.search_state.search_mark = p.search_state.search_mark.saturating_sub(n);
            if let Some(y) = p
                .search_state
                .search_idx
                .iter()
                .nth(p.search_state.search_mark)
            {
                // If the index is less than or equal to the upper_mark, then set y to the new upper_mark
                if *y < p.upper_mark {
                    command_queue.push_back(Command::Io(IoCommand::SetUpperMark(*y)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }

        Command::UserInput(InputEvent::HorizontalScroll(val)) => {
            p.screen.line_wrapping = val;
            p.reformat_display();
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }

        Command::AppendData(text) => {
            if let Some(ref mut hs) = p.help_state {
                hs.screen.orig_text.push_str(&text);
                hs.screen.line_count = hs.screen.orig_text.lines().count();
                return;
            }
            let prev_unterminated = p.screen.unterminated;
            let prev_fmt_lines_count = p.screen.formatted_lines_count();
            let append_style = p.append_str(text.as_str());

            if append_style == AppendStyle::FullRedraw {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return;
            }

            command_queue.push_back(Command::Io(IoCommand::DrawAppendedText(
                prev_unterminated,
                prev_fmt_lines_count,
                append_style,
            )));

            if p.follow_output {
                command_queue.push_back(Command::Io(IoCommand::SetUpperMark(
                    p.screen.formatted_lines_count(),
                )));
            }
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
            p.reformat_display();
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
            p.reformat_display();
        }
        #[cfg(feature = "static_output")]
        Command::SetRunNoOverflow(val) => p.run_no_overflow = val,
        #[cfg(feature = "search")]
        Command::IncrementalSearchCondition(cb) => p.search_state.incremental_search_condition = cb,
        Command::SetInputClassifier(clf) => p.input_classifier = clf,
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
                p.reformat_display();
            }
            *p.output_sink.lock() = sink;
        }
        Command::FollowOutput(follow_output)
        | Command::UserInput(InputEvent::FollowOutput(follow_output)) => {
            p.follow_output = follow_output;
            command_queue.push_back(Command::UserInput(InputEvent::UpdateUpperMark(
                p.screen.formatted_lines_count(),
            )));
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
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
        IoCommand::SetUpperMark(mut um) => {
            display::draw_for_change(out, p, &mut um)?;
            if p.is_at_eof(um) {
                p.run_hooks(Hook::EofReached);
            }
            p.upper_mark = um;
        }
        IoCommand::DrawAppendedText(prev_unterminated, prev_fmt_lines_count, append_style) => {
            let AppendStyle::PartialUpdate(bounds) = append_style else {
                unreachable!();
            };
            let fmt_lines = p.render_rows_for_display(bounds.0, bounds.1);
            display::draw_append_text(
                out,
                p.rows,
                prev_unterminated,
                prev_fmt_lines_count,
                &fmt_lines,
            )?;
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

    p.reformat_display();
    // If the query matched nothing, keep the current view and tell the user instead of jumping
    if let Some(&upper_mark) = p
        .search_state
        .search_idx
        .iter()
        .nth(p.search_state.search_mark)
    {
        p.upper_mark = upper_mark;
    } else {
        command_queue.push_back(Command::SendMessage("Pattern not found".to_string()));
    }
    command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
}

#[cfg(test)]
mod tests {
    use super::super::commands::{Command, IoCommand};
    use super::handle_event;
    use crate::{PagerState, input::InputEvent, minus_core::CommandQueue, state::Selection};
    use std::fmt::Write;
    use std::sync::{Arc, atomic::AtomicBool};

    const TEST_STR: &str = "This is some sample text";

    // Tests for event emitting functions of Pager
    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn set_data() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetData(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.screen.formatted_lines, vec![TEST_STR.to_string()]);
    }

    #[test]
    fn append_str() {
        let mut ps = PagerState::new().unwrap();
        let ev1 = Command::AppendData(format!("{TEST_STR}\n"));
        let ev2 = Command::AppendData(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev1,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        handle_event(
            ev2,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            ps.screen.formatted_lines,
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
        ps.screen.orig_text = "original text\n".to_string();
        ps.reformat_display();
        ps.upper_mark = 0;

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
        assert!(ps.screen.orig_text.contains("COMMAND SUMMARY"));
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
        assert_eq!(ps.screen.orig_text, "original text\n");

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
        assert_eq!(ps.screen.orig_text, "original text\n");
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
        ps.screen.orig_text = (0..10).fold(String::new(), |mut t, idx| {
            let _ = writeln!(t, "line {idx}");
            t
        });
        ps.reformat_display();
        ps.upper_mark = 3;
        ps.selection_anchor = Some(Selection {
            absolute_row: 3,
            col: 0,
        });
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 0 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 2);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 2,
                col: 0,
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_scrolls_down_at_bottom_edge() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..10).fold(String::new(), |mut t, idx| {
            let _ = writeln!(t, "line {idx}");
            t
        });
        ps.reformat_display();
        ps.upper_mark = 3;
        ps.selection_anchor = Some(Selection {
            absolute_row: 3,
            col: 0,
        });
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 4 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 4);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 7,
                col: 0,
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_clamps_scroll_at_bottom_bound() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..6).fold(String::new(), |mut t, idx| {
            let _ = writeln!(t, "line {idx}");
            t
        });
        ps.reformat_display();
        ps.upper_mark = 2;
        ps.selection_anchor = Some(Selection {
            absolute_row: 2,
            col: 0,
        });
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 10 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 2);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 5,
                col: 0,
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_respects_frozen_header() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..10).fold(String::new(), |mut text, i| {
            let _ = writeln!(text, "line {i}");
            text
        });
        ps.reformat_display();
        ps.frozen_lines = 2;
        ps.upper_mark = 3;
        ps.selection_anchor = Some(Selection {
            absolute_row: 3,
            col: 0,
        });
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
        assert_eq!(ps.upper_mark, 3);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 0,
                col: 0,
            })
        );
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        send(&mut ps, &mut queue, 1);
        assert_eq!(ps.upper_mark, 3);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 1,
                col: 0,
            })
        );
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        // The top content row scrolls up, clamped to the frozen header.
        send(&mut ps, &mut queue, 2);
        assert_eq!(ps.upper_mark, 2);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 2,
                col: 0,
            })
        );
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        // The bottom content edge scrolls down and selects the last visible row.
        send(&mut ps, &mut queue, 4);
        assert_eq!(ps.upper_mark, 3);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 4,
                col: 0,
            })
        );
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn move_to_next_match_respects_frozen_layout() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..10).fold(String::new(), |mut text, i| {
            let _ = writeln!(text, "line {i}");
            text
        });
        ps.reformat_display();
        ps.frozen_lines = 2;
        ps.upper_mark = 0;
        ps.search_state.search_term = Some(regex::Regex::new("line.*").unwrap());
        ps.search_state.search_idx = [4, 9].into_iter().collect();
        let mut queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::MoveToNextMatch(2)),
            &mut ps,
            &mut queue,
            &Arc::new(AtomicBool::new(false)),
        );

        // Match 9 is beyond max_upper_mark 8 for the frozen layout, so the previous
        // match at row 4 is selected instead.
        assert_eq!(ps.search_state.search_mark, 0);
        assert!(matches!(
            queue.pop_front(),
            Some(Command::UserInput(InputEvent::UpdateUpperMark(4)))
        ));
        assert_eq!(
            queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawPrompt))
        );
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn copy_selection_clears_selection_and_redraws() {
        let mut ps = PagerState::new().unwrap();
        ps.selection = Some(Selection {
            absolute_row: 0,
            col: 0,
        });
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
            Command::AppendData("alpha\nbeta\ngamma\n".to_string()),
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

        assert_eq!(ps.upper_mark, 2);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn search_query_without_match_does_not_panic() {
        use crate::search::FetchInputResult;

        let mut ps = PagerState::new().unwrap();
        let mut command_queue = CommandQueue::new_zero();
        handle_event(
            Command::AppendData("alpha\nbeta\ngamma\n".to_string()),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        command_queue = CommandQueue::new_zero();
        ps.upper_mark = 1;

        super::apply_search_query(
            FetchInputResult {
                string: "delta".to_string(),
                compiled_regex: None,
            },
            &mut ps,
            &mut command_queue,
        );

        assert!(ps.search_state.search_idx.is_empty());
        assert_eq!(ps.upper_mark, 1);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::SendMessage("Pattern not found".to_string()))
        );
    }
}
