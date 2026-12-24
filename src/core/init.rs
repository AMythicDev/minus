//! Contains functions that initialize minus
//!
//! This module provides two main functions:-
//! * The [`init_core`] function which is responsible for setting the initial state of the
//!   Pager, do environment checks and initializing various core functions on either async
//!   tasks or native threads depending on the feature set
//!
//! * The [`start_reactor`] function displays the displays the output and also polls
//!   the [`Receiver`] held inside the [`Pager`] for events. Whenever a event is
//!   detected, it reacts to it accordingly.
use crate::{
    OutputSink, Pager, PagerState,
    error::MinusError,
    hooks::Hook,
    input::InputEvent,
    minus_core::{
        RunMode,
        commands::Command,
        ev_handler::handle_event,
        utils::{display::draw_full, term},
    },
};

#[cfg(feature = "dynamic_output")]
use super::commands::IoCommand;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use crossterm::event;
use std::{
    panic,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(feature = "search")]
use parking_lot::Condvar;
use parking_lot::Mutex;
#[cfg(feature = "dynamic_output")]
use parking_lot::MutexGuard;

use super::{CommandQueue, RUNMODE};
#[cfg(feature = "dynamic_output")]
use crate::scan::SCAN_SLICE;

/// The main entry point of minus
///
/// This is called by both [`dynamic_paging`](crate::dynamic_paging) and
/// [`page_all`](crate::page_all) functions.
///
/// It first receives all events present inside the [`Pager`]'s receiver
/// and creates the initial state that to be stored inside the [`PagerState`]
///
/// Then it checks if the minus is running in static mode and does some checks:-
/// * If output sink is not a terminal screen, that is if it is a file or block
///   device, minus will write all the data at once to the output sink and quit
///
/// * If the size of the data is less than the available number of rows in the terminal
///   then it displays everything on the main screen at once and quits. This
///   behaviour can be turned off if [`Pager::set_run_no_overflow`] is called
///   by the main application
// Sorry... this behaviour would have been cool to have in async mode, just think about it!!! Many
// implementations were proposed but none were perfect
// It is because implementing this especially with line wrapping and terminal scrolling
// is a a nightmare because terminals are really naughty and more when you have to fight with it
// using your library... your only weapon
// So we just don't take any more proposals about this. It is really frustating to
// to thoroughly test each implementation and fix out all rough edges around it
///   Next it initializes the runtime and calls [`start_reactor`] and a [`event reader`] which is
///   selected based on the enabled feature set:-
///
/// # Errors
///
/// Setting/cleaning up the terminal can fail and IO to/from the terminal can
/// fail.
///
/// [`event reader`]: event_reader
#[allow(clippy::module_name_repetitions)]
#[allow(clippy::too_many_lines)]
pub fn init_core(pager: &Pager, rm: RunMode) -> std::result::Result<(), MinusError> {
    // Is the event reader running
    #[cfg(feature = "search")]
    let input_thread_running = Arc::new((Mutex::new(true), Condvar::new()));

    assert_eq!(
        *super::RUNMODE.lock(),
        RunMode::Uninitialized,
        "Failed to set the RUNMODE. This is caused probably because another instance of minus is already running"
    );

    #[allow(unused_mut)]
    let mut ps = crate::state::PagerState::generate_initial_state(&pager.rx)?;
    *super::RUNMODE.lock() = rm;
    ps.run_hooks(Hook::PrePagerStart);

    let output_sink = ps.output_sink.clone();

    // Static mode checks
    #[cfg(all(feature = "static_output", not(test)))]
    if *RUNMODE.lock() == RunMode::Static {
        use super::utils::display::write_raw_lines;
        let mut out = output_sink.lock();
        // If output sink is not a tty, write everything and quit
        if !out.is_tty() {
            let lines: Vec<String> = (0..ps.data_source.line_count())
                .filter_map(|idx| ps.data_source.line(idx))
                .collect();
            write_raw_lines(&mut *out, &lines, None)?;
            drop(out);
            *RUNMODE.lock() = RunMode::Uninitialized;
            return Ok(());
        }
        // If number of lines of text is less than available rows, write everything and quit
        // unless run_no_overflow is set to true
        let rows: Vec<String> = crate::screen::rows_from(
            ps.data_source.as_ref(),
            &ps.layout(),
            crate::ViewCursor::TOP,
            ps.rows + 1,
        )
        .into_iter()
        .map(|(_, row)| row)
        .collect();
        if rows.len() <= ps.rows && !ps.run_no_overflow {
            #[cfg(feature = "kitty_graphics")]
            for image in &ps.images {
                std::io::Write::write_all(&mut *out, image.transmit.as_bytes())?;
            }
            write_raw_lines(&mut *out, &rows, Some("\r"))?;
            drop(out);
            *RUNMODE.lock() = RunMode::Uninitialized;
            return Ok(());
        }
    }

    // Setup terminal, adjust line wraps and get rows
    #[cfg(not(test))]
    term::setup(&mut *output_sink.lock())?;

    // Has the user quit
    let is_exited = Arc::new(AtomicBool::new(false));
    let is_exited2 = is_exited.clone();

    {
        let panic_hook = panic::take_hook();
        let panic_sink = output_sink.clone();
        panic::set_hook(Box::new(move |pinfo| {
            is_exited2.store(true, std::sync::atomic::Ordering::SeqCst);
            // While silently ignoring error is considered a bad practice, we are forced to do it here
            // as we cannot use the ? and panicking here will (probably?) cause an immediate abort
            let mut out2 = panic_sink.lock();
            drop(term::cleanup(&mut *out2, true));
            drop(out2);
            panic_hook(pinfo);
        }));
    }

    let ps_mutex = Arc::new(Mutex::new(ps));

    let evtx = pager.tx.clone();
    let rx = pager.rx.clone();

    let p1 = ps_mutex.clone();

    #[cfg(feature = "search")]
    let input_thread_running2 = input_thread_running.clone();

    std::thread::scope(|s| -> crate::Result {
        let is_exited3 = is_exited.clone();
        let is_exited4 = is_exited.clone();
        let output_sink2 = output_sink.clone();
        let ps_mutex2 = ps_mutex.clone();
        let rx2 = rx.clone();

        let t1 = s.spawn(move || {
            let res = event_reader(
                &evtx,
                &p1,
                #[cfg(feature = "search")]
                &input_thread_running2,
                &is_exited3,
            );

            if res.is_err() {
                is_exited3.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            res
        });
        let t2 = s.spawn(move || {
            let res = start_reactor(
                &rx2,
                &ps_mutex2,
                &output_sink2,
                #[cfg(feature = "search")]
                &input_thread_running,
                &is_exited4,
            );

            if res.is_err() {
                is_exited4.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            res
        });

        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();

        if r1.is_err() || r2.is_err() {
            *RUNMODE.lock() = RunMode::Uninitialized;
            #[cfg(not(test))]
            term::cleanup(&mut *output_sink.lock(), true)?;
        }

        r1?;
        r2?;
        Ok(())
    })
}

/// Continuously displays the output and reacts to events
///
/// This function displays the output continuously while also checking for user inputs.
///
/// Whenever a event like a user input or instruction from the main application is detected
/// it will call [`handle_event`] to take required action for the event.
/// Then it will be do some checks if it is really necessory to redraw the screen
/// and redraw if it event requires it to do so.
///
/// For example if all rows in a terminal aren't filled and the data source grows, it is
/// absolutely necessary to update the screen immediately; while if the page doesn't reach the
/// end of the text, we can omit to redraw the screen.
#[allow(clippy::too_many_lines)]
fn start_reactor(
    rx: &Receiver<Command>,
    ps: &Arc<Mutex<PagerState>>,
    output_sink: &Arc<Mutex<Box<dyn OutputSink>>>,
    #[cfg(feature = "search")] input_thread_running: &Arc<(Mutex<bool>, Condvar)>,
    is_exited: &Arc<AtomicBool>,
) -> Result<(), MinusError> {
    let mut command_queue = CommandQueue::new();

    {
        let mut p = ps.lock();
        if p.follow_output {
            p.go_to_end();
        }
        draw_full(&mut *output_sink.lock(), &mut p)?;
        p.run_hooks(Hook::PostPagerStart);
    }

    let run_mode = *RUNMODE.lock();
    match run_mode {
        #[cfg(feature = "dynamic_output")]
        RunMode::Dynamic => loop {
            if is_exited.load(Ordering::SeqCst) {
                delete_images(&mut *output_sink.lock(), &ps.lock());
                term::cleanup(&mut *output_sink.lock(), true)?;
                ps.lock().run_hooks(Hook::PostPagerExit);
                let mut rm = RUNMODE.lock();
                *rm = RunMode::Uninitialized;
                drop(rm);
                break;
            }

            let scanning = ps.lock().scan_job.is_some();
            let next_command = if !command_queue.is_empty() {
                Some(command_queue.pop_front().unwrap())
            } else if scanning {
                // Don't wait: the scan has work to do between the commands
                rx.try_recv().ok()
            } else {
                // A timeout instead of a blocking receive so that changes in the data source
                // are polled while waiting for commands
                rx.recv_timeout(std::time::Duration::from_millis(100)).ok()
            };

            let mut p = ps.lock();
            if let Some(Command::Io(ic)) = next_command {
                use crate::minus_core::ev_handler::handle_io_command;

                handle_io_command(
                    ic,
                    &mut *output_sink.lock(),
                    &mut p,
                    &mut command_queue,
                    #[cfg(feature = "search")]
                    input_thread_running,
                )?;
            } else if let Some(command) = next_command {
                handle_event(command, &mut p, &mut command_queue, is_exited);
            }

            if command_queue.is_empty() {
                if p.scan_job.is_some() {
                    p.step_scan(Some(SCAN_SLICE), &mut command_queue);
                } else if p.source_changed(p.data_source.as_ref()) {
                    // The source differs from what minus has scanned: scan what changed
                    let old_count = p.screen.line_count;
                    p.refresh_from_source();
                    if p.follow_output && p.go_to_end() {
                        p.run_hooks(Hook::EofReached);
                    }
                    if p.follow_output || p.growth_is_on_screen(old_count) {
                        command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                    }
                }
            }
            if p.scan_job.is_some() {
                // The input thread needs the state to classify keys: let it in before the next slice
                MutexGuard::unlock_fair(p);
            }
        },
        #[cfg(feature = "static_output")]
        RunMode::Static => {
            loop {
                if is_exited.load(Ordering::SeqCst) {
                    // Cleanup the screen
                    //
                    // This is not needed in dynamic paging because this is already handled by handle_event
                    delete_images(&mut *output_sink.lock(), &ps.lock());
                    term::cleanup(&mut *output_sink.lock(), true)?;
                    ps.lock().run_hooks(Hook::PostPagerExit);

                    let mut rm = RUNMODE.lock();
                    *rm = RunMode::Uninitialized;
                    drop(rm);

                    break;
                }
                let next_command = if command_queue.is_empty() {
                    rx.recv()
                } else {
                    Ok(command_queue.pop_front().unwrap())
                };

                let mut p = ps.lock();

                if let Ok(Command::Io(ic)) = next_command {
                    use crate::minus_core::ev_handler::handle_io_command;

                    handle_io_command(
                        ic,
                        &mut *output_sink.lock(),
                        &mut p,
                        &mut command_queue,
                        #[cfg(feature = "search")]
                        input_thread_running,
                    )?;
                } else if let Ok(command) = next_command {
                    handle_event(command, &mut p, &mut command_queue, is_exited);
                }
                // Nothing else runs in static mode, so scans don't need slicing
                p.step_scan(None, &mut command_queue);
            }
        }
        RunMode::Uninitialized => panic!(
            "Static variable RUNMODE set to uninitialized.\
This is most likely a bug. Please open an issue to the developers"
        ),
    }
    Ok(())
}

/// Free the images the terminal holds for this pager
///
/// shortcut: not done when the pager panics, the terminal drops them with the alternate screen
#[cfg(feature = "kitty_graphics")]
fn delete_images(out: &mut dyn OutputSink, ps: &PagerState) {
    for image in &ps.images {
        // The terminal is going away anyway if this fails
        drop(out.write_all(crate::kitty::delete_seq(image.id).as_bytes()));
    }
}

#[cfg(not(feature = "kitty_graphics"))]
const fn delete_images(_: &mut dyn OutputSink, _: &PagerState) {}

fn event_reader(
    evtx: &Sender<Command>,
    ps: &Arc<Mutex<PagerState>>,
    #[cfg(feature = "search")] user_input_active: &Arc<(Mutex<bool>, Condvar)>,
    is_exited: &Arc<AtomicBool>,
) -> Result<(), MinusError> {
    loop {
        if is_exited.load(Ordering::SeqCst) {
            break;
        }

        #[cfg(feature = "search")]
        {
            let (lock, cvar) = (&user_input_active.0, &user_input_active.1);
            cvar.wait_while(&mut lock.lock(), |pending| !*pending);
        }

        if event::poll(std::time::Duration::from_millis(100))
            .map_err(|e| MinusError::HandleEvent(e.into()))?
        {
            let ev = event::read().map_err(|e| MinusError::HandleEvent(e.into()))?;
            let mut guard = ps.lock();
            // Get the events
            let input = guard.input_register.classify_input(ev, &guard);
            if let Some(iev) = input {
                if !matches!(iev, InputEvent::Number(_)) {
                    guard.prefix_num.clear();
                    guard.format_prompt();
                }
                if let Err(TrySendError::Disconnected(_)) = evtx.try_send(Command::UserInput(iev)) {
                    break;
                }
            } else {
                guard.prefix_num.clear();
                guard.format_prompt();
            }
        }
    }
    Result::<(), MinusError>::Ok(())
}
