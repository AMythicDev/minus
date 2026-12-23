//! Proivdes the [Pager] type

use crate::{
    ExitStrategy, LineNumbers, OutputSink,
    error::MinusError,
    hooks::{Hook, HookCallback},
    input::{InputEvent, definitions, hashed_event_register::EventWrapper},
    minus_core::commands::{Command, InputType},
    source::DataSource,
    state::PagerState,
};
use crossbeam_channel::{Receiver, Sender};
use crossterm::event::Event;
use std::borrow::Cow;

#[cfg(feature = "search")]
use crate::minus_core::commands::IncrementalSearchCondition;

/// A communication bridge between the main application and the pager.
///
/// The [Pager] type which is a bridge between your application and running
/// the running pager. Its the single most important type with which you will be interacting the
/// most while working with minus. It allows you to send data, configure UI settings and also
/// configure the key/mouse bindings.
///
/// You can
/// - send data and
/// - set configuration options
///
/// before or while the pager is running.
///
/// [`Pager`] never holds the text itself — the text lives in a [`DataSource`]
/// which the application owns and feeds by its own means. Hand the source over with
/// [`Pager::set_data_source`] and minus reads lines from it on demand. For example, you can
/// feed a source while the pager runs:
///
/// ```
/// use minus::{Pager, source::InMemorySource};
///
/// let source = InMemorySource::new();
/// let mut pager = Pager::new();
///
/// // minus reads lines from this source; the app feeds it through its own means
/// pager.set_data_source(source.clone()).unwrap();
/// source.append("Hello World\n");
#[derive(Clone)]
pub struct Pager {
    pub(crate) tx: Sender<Command>,
    pub(crate) rx: Receiver<Command>,
}

impl Pager {
    /// Initialize a new pager
    ///
    /// # Example
    /// ```
    /// let pager = minus::Pager::new();
    /// ```
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { tx, rx }
    }

    /// Set the [`DataSource`] the pager reads text from
    ///
    /// The source becomes the single storage of the text: minus reads lines from it on demand
    /// and never writes text into it. Sources that grow over time (dynamic feeds) are fed by
    /// the application itself through its own means; minus notices new data while the pager
    /// runs. An [`InMemorySource`](crate::source::InMemorySource) is a shared handle: give the
    /// pager a clone and keep the original to feed it. A source of your own that is shared across
    /// threads can be wrapped in an `Arc<Mutex<_>>`, which implements [`DataSource`] too.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::{Pager, source::InMemorySource};
    ///
    /// let pager = Pager::new();
    /// pager.set_data_source(InMemorySource::from("Hello\nWorld\n")).expect("Failed to send data to the pager");
    /// ```
    pub fn set_data_source<S: DataSource>(&self, source: S) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetDataSource(Box::new(source)))?)
    }

    /// Set line number configuration for the pager
    ///
    /// See [`LineNumbers`] for available options
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::{Pager, LineNumbers};
    ///
    /// let pager = Pager::new();
    /// pager.set_line_numbers(LineNumbers::Enabled).expect("Failed to communicate with the pager");
    /// ```
    pub fn set_line_numbers(&self, l: LineNumbers) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetLineNumbers(l))?)
    }

    /// Set the number of logical lines at the top of the output that stay fixed
    /// while the remaining content scrolls beneath them.
    ///
    /// This is useful for keeping a header row (or rows) visible while scrolling
    /// through long output, similar to a sticky table header.
    ///
    /// Each logical line is frozen as a whole, so a wrapped line keeps all of its
    /// display rows in the header. The effective header is capped at the terminal
    /// height minus the prompt row; requesting more lines than fit, or more lines
    /// than the output contains, freezes as many lines as fit.
    ///
    /// Note that when `n > 0` scrolling falls back to a full redraw instead of
    /// the incremental partial-scroll optimization, because the frozen region
    /// makes the incremental path incorrect.
    ///
    /// Pass `0` to disable the sticky header (the default).
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_frozen_lines(1).expect("Failed to communicate with the pager");
    /// ```
    pub fn set_frozen_lines(&self, n: usize) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetFrozenLines(n))?)
    }

    /// Set the text displayed at the bottom prompt
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    /// This is because, the pager reserves only one line for showing the prompt
    /// and a newline will cause it to span multiple lines, breaking the display
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_prompt("my prompt").expect("Failed to send data to the pager");
    /// ```
    pub fn set_prompt(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(!text.contains('\n'), "Prompt cannot contain newlines");
        Ok(self.tx.send(Command::SetPrompt(text))?)
    }

    /// Send a message to be displayed the prompt area
    ///
    /// The text message is temporary and will get cleared whenever the use
    /// rdoes a action on the terminal like pressing a key or scrolling using the mouse.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    /// This is because, the pager reserves only one line for showing the prompt
    /// and a newline will cause it to span multiple lines, breaking the display
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.send_message("An error occurred").expect("Failed to send data to the pager");
    /// ```
    pub fn send_message(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(!text.contains('\n'), "Message cannot contain newlines");
        Ok(self.tx.send(Command::SendMessage(text))?)
    }

    /// Set the default exit strategy.
    ///
    /// This controls how the pager will behave when the user presses `q` or `Ctrl+C`.
    /// See [`ExitStrategy`] for available options
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// ```
    /// use minus::{Pager, ExitStrategy};
    ///
    /// let pager = Pager::new();
    /// pager.set_exit_strategy(ExitStrategy::ProcessQuit).expect("Failed to communicate with the pager");
    /// ```
    #[deprecated(
        since = "5.7.0",
        note = "Add a callback for [`PostPagerExit`](crate::hooks::Hook::PostPagerExit) hook. See [`hooks`](crate::hooks) for more info."
    )]
    pub fn set_exit_strategy(&self, es: ExitStrategy) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetExitStrategy(es))?)
    }

    /// Set whether to display pager if there's less data than
    /// available screen height
    ///
    /// When this is set to false, the pager will simply print all the lines
    /// to the main screen and immediately quit if the number of lines to
    /// display is less than the available columns in the terminal.
    /// Setting this to true will cause a full pager to start and display the data
    /// even if there is less number of lines to display than available rows.
    ///
    /// This is only available in static output mode as the size of the data is
    /// known beforehand.
    /// In async output the pager can receive more data anytime
    ///
    /// By default this is set to false
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_run_no_overflow(true).expect("Failed to communicate with the pager");
    /// ```
    #[cfg(feature = "static_output")]
    #[cfg_attr(docsrs, doc(cfg(feature = "static_output")))]
    pub fn set_run_no_overflow(&self, val: bool) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetRunNoOverflow(val))?)
    }

    /// Whether to allow scrolling horizontally
    ///
    /// Setting this to `true` implicitly disables line wrapping
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.horizontal_scroll(true).expect("Failed to communicate with the pager");
    /// ```
    pub fn horizontal_scroll(&self, value: bool) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::LineWrapping(!value))?)
    }

    /// Map key bindings to a callback
    ///
    /// This function maps a list of key descriptions to a callback function.
    ///
    /// # Panics
    /// This function panics if any item of `desc` does not follow the syntax for defining key
    /// events as described in the [input](crate::input) module.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    /// use minus::input::InputEvent;
    ///
    /// let pager = Pager::new();
    /// pager.map_keys(vec!["c-c", "q"], "quit", |_, _| InputEvent::Exit).unwrap();
    /// ```
    pub fn map_keys<C, I, S>(
        &self,
        desc: I,
        help: impl Into<Cow<'static, str>>,
        cb: C,
    ) -> Result<(), MinusError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
        C: Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    {
        let desc_strs = desc
            .into_iter()
            .map(|s| Event::Key(definitions::keydefs::parse_key_event(s.as_ref())).into())
            .collect::<Vec<EventWrapper>>();
        Ok(self.tx.send(Command::AddInputBinding(
            InputType::KeyMouse(desc_strs),
            help.into(),
            Box::new(cb),
        ))?)
    }

    /// Map mouse bindings to a callback
    ///
    /// This function maps a list of mouse descriptions to a callback function.
    ///
    /// # Panics
    /// This function panics if any item of `desc` does not follow the syntax for defining mouse
    /// events as described in the [input](crate::input) module.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    /// use minus::input::InputEvent;
    ///
    /// let pager = Pager::new();
    /// pager.map_mouses(vec!["scroll:up"], |_, _| {
    ///     InputEvent::Scroll(-5)
    /// }).unwrap();
    /// ```
    pub fn map_mouses<C, I, S>(&self, desc: I, cb: C) -> Result<(), MinusError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
        C: Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    {
        let desc_strs = desc
            .into_iter()
            .map(|s| Event::Mouse(definitions::mousedefs::parse_mouse_event(s.as_ref())).into())
            .collect::<Vec<EventWrapper>>();
        Ok(self.tx.send(Command::AddInputBinding(
            InputType::KeyMouse(desc_strs),
            Cow::Borrowed(""),
            Box::new(cb),
        ))?)
    }

    /// Map resize event to a callback
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    /// use minus::input::InputEvent;
    /// use minus::input::crossterm_event::Event;
    ///
    /// let pager = Pager::new();
    /// pager.map_resize(|ev, _| {
    ///     let Event::Resize(cols, rows) = ev else { unreachable!() };
    ///     InputEvent::UpdateTermArea(cols as usize, rows as usize)
    /// }).unwrap();
    /// ```
    pub fn map_resize<C>(&self, cb: C) -> Result<(), MinusError>
    where
        C: Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    {
        Ok(self
            .tx
            .send(Command::AddInputBinding(
                InputType::Resize,
                Cow::Borrowed(""),
                Box::new(cb),
            ))?)
    }

    /// Map all events that fail to match any other binding to a callback
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    /// use minus::input::InputEvent;
    ///
    /// let pager = Pager::new();
    /// pager.map_wild_event(|_, _| InputEvent::Ignore).unwrap();
    /// ```
    pub fn map_wild_event<C>(&self, cb: C) -> Result<(), MinusError>
    where
        C: Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    {
        Ok(self
            .tx
            .send(Command::AddInputBinding(
                InputType::Wild,
                Cow::Borrowed(""),
                Box::new(cb),
            ))?)
    }

    /// Clear key bindings
    ///
    /// If any element of `desc` contains `*`, all key bindings will be cleared.
    ///
    /// # Panics
    /// This function panics if any item of `desc` does not follow the syntax for defining key
    /// events as described in the [input](crate::input) module.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.clear_keys(["q"]).unwrap();
    /// // Clear all key bindings
    /// pager.clear_keys(["*"]).unwrap();
    /// ```
    pub fn clear_keys<I, S>(&self, desc: I) -> Result<(), MinusError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut all = false;
        let mut desc_vec = Vec::new();
        for s in desc {
            let s = s.as_ref();
            if s.contains('*') {
                all = true;
                break;
            }
            desc_vec.push(Event::Key(definitions::keydefs::parse_key_event(s)).into());
        }

        if all {
            Ok(self
                .tx
                .send(Command::RemoveInputBinding(InputType::AllKeys))?)
        } else {
            Ok(self
                .tx
                .send(Command::RemoveInputBinding(InputType::KeyMouse(desc_vec)))?)
        }
    }

    /// Clear mouse bindings
    ///
    /// If any element of `desc` contains `*`, all mouse bindings will be cleared.
    ///
    /// # Panics
    /// This function panics if any item of `desc` does not follow the syntax for defining mouse
    /// events as described in the [input](crate::input) module.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.clear_mouse(["scroll:up"]).unwrap();
    /// // Clear all mouse bindings
    /// pager.clear_mouse(["*"]).unwrap();
    /// ```
    pub fn clear_mouse<I, S>(&self, desc: I) -> Result<(), MinusError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut all = false;
        let mut desc_vec = Vec::new();
        for s in desc {
            let s = s.as_ref();
            if s.contains('*') {
                all = true;
                break;
            }
            desc_vec.push(Event::Mouse(definitions::mousedefs::parse_mouse_event(s)).into());
        }

        if all {
            Ok(self
                .tx
                .send(Command::RemoveInputBinding(InputType::AllMouses))?)
        } else {
            Ok(self
                .tx
                .send(Command::RemoveInputBinding(InputType::KeyMouse(desc_vec)))?)
        }
    }

    /// Clear resize event callback
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.clear_resize().unwrap();
    /// ```
    pub fn clear_resize(&self) -> Result<(), MinusError> {
        Ok(self
            .tx
            .send(Command::RemoveInputBinding(InputType::Resize))?)
    }

    /// Clear wild event callback
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.clear_wild_event().unwrap();
    /// ```
    pub fn clear_wild_event(&self) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::RemoveInputBinding(InputType::Wild))?)
    }

    /// Add a function to be called when a specific [`Hook`] is triggered
    ///
    /// The `id` parameter is a unique identifier for the callback. If you don't care about the
    /// `id`, pass `0` and minus will automatically assign a unique ID.
    ///
    /// # Panics
    /// This function will panic if a callback with the same `id` is already registered for the
    /// given `hook`.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    pub fn add_hook(&self, hook: Hook, id: u64, cb: HookCallback) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::AddHook(hook, id, cb))?)
    }

    /// Remove a callback
    ///
    /// This function will return `false` if the callback is not found.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    pub fn remove_hook(&self, hook: Hook, id: u64) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::RemoveHook(hook, id))?)
    }

    /// Override the condition for running incremental search
    ///
    /// See [Incremental Search](../search/index.html#incremental-search) to know more on how this
    /// works
    ///
    /// # Errors
    /// This function will returns a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be send to the receiver end.
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, doc(cfg(feature = "search")))]
    pub fn set_incremental_search_condition(
        &self,
        cb: IncrementalSearchCondition,
    ) -> crate::Result {
        self.tx.send(Command::SetIncrementalSearchCondition(cb))?;
        Ok(())
    }

    /// Control whether to show the prompt
    ///
    /// Many applications don't want the prompt to be displayed at all. This function can be used to completely turn
    /// off the prompt. Passing `false` to this will stops the prompt from displaying and instead a blank line will
    /// be displayed.
    ///
    /// Note that This merely stop the prompt from being shown. Your application can still update the
    /// prompt and send messages to the user but it won't be shown until the prompt isn't re-enabled.
    /// The prompt section will also be used when user opens the search prompt to type a search query.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the mus's receiving end
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.show_prompt(false).unwrap();
    /// ```
    pub fn show_prompt(&self, show: bool) -> crate::Result {
        self.tx.send(Command::ShowPrompt(show))?;
        Ok(())
    }

    /// Adds a function that will be called when the user quits the pager
    ///
    /// Multiple functions can be stored for calling when the user quits. These functions
    /// run sequentially in the order they were added
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// fn hello() {
    ///     println!("Hello");
    /// }
    ///
    /// let pager = Pager::new();
    /// pager.add_exit_callback(Box::new(hello)).expect("Failed to communicate with the pager");
    /// ```
    pub fn add_exit_callback(
        &self,
        cb: Box<dyn FnMut() + Send + Sync + 'static>,
    ) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::AddExitCallback(cb))?)
    }

    /// Configures follow output
    ///
    /// When set to true, minus ensures that the user's screen always follows the end part of the
    /// output. By default it is turned off.
    ///
    /// This is similar to [`InputEvent::FollowOutput`](crate::input::InputEvent::FollowOutput) except that
    /// this is used to control it from the application's side.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if
    /// the data could not be sent to the mus's receiving end
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.follow_output(true).unwrap();
    /// ```
    pub fn follow_output(&self, follow_output: bool) -> crate::Result {
        self.tx.send(Command::FollowOutput(follow_output))?;
        Ok(())
    }

    /// Set the output sink for the pager.
    ///
    /// By default, minus writes all output to [`std::io::stdout`]. This function allows you
    /// to redirect the pager to another output destination, such as [`std::io::stderr`] or `/dev/tty`
    /// (via [`std::fs::File`]).
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver.
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_output_sink(std::io::stderr()).unwrap();
    /// ```
    pub fn set_output_sink<S: OutputSink>(&self, sink: S) -> crate::Result {
        self.tx.send(Command::SetOutputSink(Box::new(sink)))?;
        Ok(())
    }
}

impl Default for Pager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "dynamic_output")]
    #[test]
    fn basic_dynamic_paging() {
        use super::*;
        use crate::{RunMode, input::InputEvent, minus_core::RUNMODE};

        // Need to reset this since this test is run in the same process as other tests and they
        // change the runmode, which causes this test to fail since everything assumes the runmode
        // isn't already set.
        *RUNMODE.lock() = RunMode::Uninitialized;

        let pager = Pager::new();
        pager.follow_output(true).unwrap();

        let pager2 = pager.clone();

        std::thread::scope(|s| {
            s.spawn(move || crate::dynamic_pager::dynamic_paging(pager2));
            s.spawn(move || {
                // Let the pager to initialize before sending a **USER INPUT**.
                std::thread::sleep(std::time::Duration::from_millis(50));
                pager.tx.send(Command::UserInput(InputEvent::Exit)).unwrap();
            });
        });

        assert_eq!(*RUNMODE.lock(), RunMode::Uninitialized);
    }
}
