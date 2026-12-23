//! Provides the [`Command`] enum and all its related implementations
//!
//! This module only declares the [Command] type. To know how they are handled internally see
//! the [`ev_handler`](super::ev_handler).

use std::borrow::Cow;
use std::fmt::Debug;

use crate::{
    ExitStrategy, LineNumbers, OutputSink,
    hooks::{Hook, HookCallback},
    input::{self, InputEvent, hashed_event_register::EventWrapper},
    source::DataSource,
};

#[cfg(feature = "search")]
use crate::search::SearchOpts;

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum IoCommand {
    RedrawPrompt,
    RedrawDisplay,
    /// The view scrolled by this many rows (negative is up): draw the change
    ScrollDraw(isize),
    #[cfg(feature = "search")]
    FetchSearchQuery,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputType {
    KeyMouse(Vec<EventWrapper>),
    AllKeys,
    AllMouses,
    Resize,
    Wild,
}

#[cfg(feature = "search")]
pub type IncrementalSearchCondition =
    Box<dyn Fn(&SearchOpts, &str) -> bool + Send + Sync + 'static>;

/// Different events that can be encountered while the pager is running
#[non_exhaustive]
#[allow(private_interfaces)]
pub enum Command {
    // User input
    UserInput(InputEvent),

    // Data related
    SetDataSource(Box<dyn DataSource>),

    // Prompt related
    SendMessage(String),
    ShowPrompt(bool),
    SetPrompt(String),

    // Screen output configurations
    LineWrapping(bool),
    SetLineNumbers(LineNumbers),
    SetFrozenLines(usize),
    FollowOutput(bool),
    SetOutputSink(Box<dyn OutputSink>),

    // Configuration options
    SetExitStrategy(ExitStrategy),
    AddExitCallback(Box<dyn FnMut() + Send + Sync + 'static>),
    AddHook(Hook, u64, HookCallback),
    RemoveHook(Hook, u64),
    #[cfg(feature = "static_output")]
    SetRunNoOverflow(bool),
    #[cfg(feature = "search")]
    SetIncrementalSearchCondition(IncrementalSearchCondition),

    // Input
    AddInputBinding(InputType, Cow<'static, str>, input::InputEventBoxed),
    RemoveInputBinding(InputType),

    Io(IoCommand),
}

impl PartialEq for Command {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::SetPrompt(d1), Self::SetPrompt(d2))
            | (Self::SendMessage(d1), Self::SendMessage(d2)) => d1 == d2,
            (Self::LineWrapping(d1), Self::LineWrapping(d2)) => d1 == d2,
            (Self::SetLineNumbers(d1), Self::SetLineNumbers(d2)) => d1 == d2,
            (Self::SetFrozenLines(d1), Self::SetFrozenLines(d2)) => d1 == d2,
            (Self::ShowPrompt(d1), Self::ShowPrompt(d2)) => d1 == d2,
            (Self::SetExitStrategy(d1), Self::SetExitStrategy(d2)) => d1 == d2,
            #[cfg(feature = "static_output")]
            (Self::SetRunNoOverflow(d1), Self::SetRunNoOverflow(d2)) => d1 == d2,
            (Self::AddExitCallback(_), Self::AddExitCallback(_))
            | (Self::AddHook(..), Self::AddHook(..))
            | (Self::SetOutputSink(_), Self::SetOutputSink(_))
            | (Self::SetDataSource(_), Self::SetDataSource(_)) => true,
            (Self::RemoveHook(h1, id1), Self::RemoveHook(h2, id2)) => h1 == h2 && id1 == id2,
            #[cfg(feature = "search")]
            (Self::SetIncrementalSearchCondition(_), Self::SetIncrementalSearchCondition(_)) => {
                true
            }
            (Self::AddInputBinding(et_a, ..), Self::AddInputBinding(et_b, ..)) => et_a == et_b,
            (Self::RemoveInputBinding(et_a), Self::RemoveInputBinding(et_b)) => et_a == et_b,
            (Self::Io(a), Self::Io(b)) => a == b,
            _ => false,
        }
    }
}

impl Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SetDataSource(_) => write!(f, "SetDataSource"),
            Self::SetPrompt(text) => write!(f, "SetPrompt({text:?})"),
            Self::SendMessage(text) => write!(f, "SendMessage({text:?})"),
            Self::SetLineNumbers(ln) => write!(f, "SetLineNumbers({ln:?})"),
            Self::SetFrozenLines(n) => write!(f, "SetFrozenLines({n})"),
            Self::LineWrapping(lw) => write!(f, "LineWrapping({lw:?})"),
            Self::SetExitStrategy(es) => write!(f, "SetExitStrategy({es:?})"),
            Self::ShowPrompt(show) => write!(f, "ShowPrompt({show:?})"),
            #[cfg(feature = "search")]
            Self::SetIncrementalSearchCondition(_) => write!(f, "IncrementalSearchCondition"),
            Self::AddExitCallback(_) => write!(f, "AddExitCallback"),
            Self::AddHook(h, id, _) => write!(f, "AddHook({h:?}, {id})"),
            Self::RemoveHook(h, id) => write!(f, "RemoveHook({h:?}, {id})"),
            #[cfg(feature = "static_output")]
            Self::SetRunNoOverflow(val) => write!(f, "SetRunNoOverflow({val:?})"),
            Self::UserInput(input) => write!(f, "UserInput({input:?})"),
            Self::AddInputBinding(et, d, _) => write!(f, "AddInputBinding({et:?}, {d:?})"),
            Self::RemoveInputBinding(et) => write!(f, "RemoveInputBinding({et:?})"),
            Self::FollowOutput(follow_output) => write!(f, "FollowOutput({follow_output:?})"),
            Self::SetOutputSink(_) => write!(f, "SetOutputSink"),
            Self::Io(c) => write!(f, "Io({c:?})"),
        }
    }
}
