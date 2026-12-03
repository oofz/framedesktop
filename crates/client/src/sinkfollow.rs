//! Whether headset playback should open its stream again.
//!
//! The stream is created with a null device, so the server attaches its
//! default sink at that moment. A later default with a different name is
//! one reopen. The same name does not reopen. An empty name does not
//! reopen. A failed open leaves the stream that is already playing.
//! No Pulse library is involved here.

/// `bound` is the default sink name the open playback stream is following.
/// `None` means that name has not been seen yet, so this does not reopen.
/// The same name does not reopen. A different non-empty name does.
/// An empty observation is ignored.
pub fn should_reopen_playback(bound: Option<&str>, observed: &str) -> bool {
    match bound {
        Some(current) if !observed.is_empty() => current != observed,
        _ => false,
    }
}

/// Name follow for one playback stream.
///
/// The first non-empty name is remembered and does not reopen. Each later
/// name is one attempt. A failed attempt does not try that name again
/// until a different name is seen.
#[derive(Debug)]
pub struct Follow {
    bound: Option<String>,
    pending: Option<String>,
    /// A reopen of this name failed. The playing stream stayed.
    passed: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Keep,
    Reopen,
}

impl Follow {
    pub fn new() -> Self {
        Self { bound: None, pending: None, passed: None }
    }

    pub fn bound(&self) -> Option<&str> {
        self.bound.as_deref()
    }

    /// `Keep` when the name is empty, unchanged, already being opened,
    /// or already failed once. `Reopen` for one new name.
    pub fn observe(&mut self, name: &str) -> Step {
        if !name.is_empty() && self.passed.as_deref().is_some() && self.passed.as_deref() != Some(name)
        {
            self.passed = None;
        }
        if self.pending.is_some() {
            return Step::Keep;
        }
        if !should_reopen_playback(self.bound.as_deref(), name) {
            if self.bound.is_none() && !name.is_empty() {
                self.bound = Some(name.to_string());
            }
            return Step::Keep;
        }
        if self.passed.as_deref() == Some(name) {
            return Step::Keep;
        }
        Step::Reopen
    }

    pub fn begin(&mut self, name: &str) {
        if self.pending.is_none() && !name.is_empty() {
            self.pending = Some(name.to_string());
        }
    }

    pub fn commit(&mut self) -> Option<String> {
        let name = self.pending.take()?;
        self.bound = Some(name.clone());
        self.passed = None;
        Some(name)
    }

    /// The open failed, or the new stream was rejected. `bound` stays on
    /// the stream that is still playing.
    pub fn reject(&mut self) {
        if let Some(name) = self.pending.take() {
            self.passed = Some(name);
        }
    }
}

/// Result of one `pa_simple_new` while a stream is already playing.
#[derive(Debug, PartialEq, Eq)]
pub struct Switched<T> {
    pub playing: T,
    pub previous: Option<T>,
}

/// `opened == None` means the open failed. `playing` is unchanged, and
/// there is no previous stream to drop.
pub fn take_open<T>(playing: T, opened: Option<T>) -> Switched<T> {
    match opened {
        Some(next) => Switched { playing: next, previous: Some(playing) },
        None => Switched { playing, previous: None },
    }
}

/// The new stream rejected a write. Put the previous stream back.
pub fn restore_previous(has_previous: bool, write_accepted: bool) -> bool {
    has_previous && !write_accepted
}

/// The new stream has accepted a full playback buffer. The previous
/// stream can be released.
pub fn release_previous(has_previous: bool, write_accepted: bool, primed: usize, target: usize) -> bool {
    has_previous && write_accepted && primed >= target
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_default_sink_does_not_reopen_and_a_new_name_does() {
        assert!(!should_reopen_playback(Some("sink-a"), "sink-a"));
        assert!(should_reopen_playback(Some("sink-a"), "sink-b"));
        assert!(!should_reopen_playback(Some("sink-a"), ""));
        assert!(!should_reopen_playback(None, "sink-b"));
    }

    #[test]
    fn same_name_empty_name_and_a_new_name_and_a_failed_open_keeps_the_stream() {
        let mut follow = Follow::new();
        assert_eq!(follow.observe(""), Step::Keep);
        assert_eq!(follow.bound(), None);
        assert_eq!(follow.observe("speakers"), Step::Keep);
        assert_eq!(follow.bound(), Some("speakers"));
        assert_eq!(follow.observe("speakers"), Step::Keep);
        assert_eq!(follow.observe(""), Step::Keep);
        assert_eq!(follow.observe("buds"), Step::Reopen);

        let failed = take_open("working", None::<&str>);
        assert_eq!(failed.playing, "working");
        assert!(failed.previous.is_none());
        follow.begin("buds");
        follow.reject();
        assert_eq!(follow.bound(), Some("speakers"));
        assert_eq!(follow.observe("buds"), Step::Keep);

        let opened = take_open("working", Some("next"));
        assert_eq!(opened.playing, "next");
        assert_eq!(opened.previous.as_deref(), Some("working"));
        assert!(restore_previous(opened.previous.is_some(), false));
        assert!(!release_previous(opened.previous.is_some(), false, 5_760, 5_760));
        assert!(!release_previous(true, true, 959, 5_760));
        assert!(release_previous(true, true, 5_760, 5_760));
    }
}
