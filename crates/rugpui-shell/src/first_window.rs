//! Opening the first window in a session that has no desktop yet.
//!
//! Windows runs programs in sessions that cannot show a window: a service's, a
//! scheduled task's of the `SYSTEM` account, and the one winget's validation
//! starts an installed application in. Everything up to the window works there,
//! and then the renderer's swap chain is refused with
//! `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE` — not available at the time of the call,
//! but it may become available later. An application that takes the first answer
//! as final is gone a second after its launch, with a panic for an exit code.
//!
//! [`open_first_window`] takes the error at its word and asks again:
//!
//! ```ignore
//! cx.spawn(async move |cx| {
//!     rugpui_shell::open_first_window(cx, move |cx| {
//!         cx.open_window(options(cx), |window, cx| cx.new(|cx| Workspace::new(window, cx)))
//!     })
//!     .await
//!     .expect("failed to open the window");
//! })
//! .detach();
//! ```
//!
//! Only that one error is waited out. Any other — a driver that cannot make a
//! device, a display server that is not there — would be the same a second
//! later, and is handed back at once.

use std::time::Duration;

use anyhow::Result;
use gpui::{App, AsyncApp, Task, WindowHandle};

/// How long to leave the session alone between two attempts.
const RETRY_EVERY: Duration = Duration::from_secs(1);

/// How long to go on asking. Long enough for a session that is still being set
/// up; not forever, since a process without a window is one nobody can close.
const GIVE_UP_AFTER: Duration = Duration::from_secs(5 * 60);

/// Opens an application's first window, waiting up to five minutes for a
/// session that has no desktop to put it on.
///
/// `open` is called once per attempt and has to start from scratch each time,
/// because gpui keeps nothing of a window that failed to open. The error is the
/// last attempt's.
pub async fn open_first_window<V: 'static>(
    cx: &AsyncApp,
    open: impl FnMut(&mut App) -> Task<Result<WindowHandle<V>>>,
) -> Result<WindowHandle<V>> {
    retry_while(cx, open, lacks_a_desktop).await
}

/// [`open_first_window`], with the errors worth another attempt picked by
/// `passing`.
async fn retry_while<V: 'static>(
    cx: &AsyncApp,
    mut open: impl FnMut(&mut App) -> Task<Result<WindowHandle<V>>>,
    passing: impl Fn(&anyhow::Error) -> bool,
) -> Result<WindowHandle<V>> {
    let mut waited = Duration::ZERO;
    loop {
        let error = match cx.update(&mut open).await {
            Ok(window) => return Ok(window),
            Err(error) => error,
        };
        if waited >= GIVE_UP_AFTER || !passing(&error) {
            return Err(error);
        }
        // Once: the attempts after it fail for the same reason.
        if waited.is_zero() {
            log::warn!("no desktop to open a window on, trying again every second: {error:#}");
        }
        cx.background_executor().timer(RETRY_EVERY).await;
        waited += RETRY_EVERY;
    }
}

/// Whether `error` is the swap chain being refused for want of a desktop.
#[cfg(windows)]
fn lacks_a_desktop(error: &anyhow::Error) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_CURRENTLY_AVAILABLE;

    error.chain().any(|cause| {
        cause
            .downcast_ref::<windows::core::Error>()
            .is_some_and(|error| error.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE)
    })
}

/// No other platform starts an application without a desktop and offers it one
/// later.
#[cfg(not(windows))]
fn lacks_a_desktop(_: &anyhow::Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{
        Context, IntoElement, Render, TestAppContext, Window, WindowOptions, div, prelude::*,
    };

    use super::*;

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// Opens a window after `failures` attempts that fail, and returns how many
    /// attempts were made so far along with the eventual answer.
    #[allow(clippy::type_complexity)]
    fn launch(
        cx: &mut TestAppContext,
        failures: usize,
        passing: bool,
    ) -> (Rc<Cell<usize>>, Rc<Cell<Option<Result<(), String>>>>) {
        let attempts = Rc::new(Cell::new(0));
        let answer = Rc::new(Cell::new(None));
        cx.update(|cx| {
            let (attempts, answer) = (attempts.clone(), answer.clone());
            cx.spawn(async move |cx| {
                let opened = retry_while(
                    cx,
                    |cx| {
                        attempts.set(attempts.get() + 1);
                        if attempts.get() <= failures {
                            return Task::ready(Err(anyhow::Error::msg("no desktop")));
                        }
                        cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Blank))
                    },
                    |_| passing,
                )
                .await;
                answer.set(Some(opened.map(drop).map_err(|error| error.to_string())));
            })
            .detach();
        });
        cx.run_until_parked();
        (attempts, answer)
    }

    #[gpui::test]
    fn a_window_that_opens_is_opened_once(cx: &mut TestAppContext) {
        let (attempts, answer) = launch(cx, 0, true);
        assert_eq!(answer.take(), Some(Ok(())));
        assert_eq!(attempts.get(), 1);
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui::test]
    fn a_launch_without_a_desktop_waits_for_one(cx: &mut TestAppContext) {
        let (attempts, answer) = launch(cx, 3, true);
        assert_eq!(attempts.get(), 1, "the second attempt did not wait");
        assert_eq!(answer.take(), None, "the launch was given up");

        for _ in 0..3 {
            cx.executor().advance_clock(RETRY_EVERY);
            cx.run_until_parked();
        }
        assert_eq!(answer.take(), Some(Ok(())));
        assert_eq!(attempts.get(), 4);
        assert_eq!(cx.windows().len(), 1, "a failed attempt left a window");
    }

    #[gpui::test]
    fn an_error_that_will_not_pass_is_handed_back_at_once(cx: &mut TestAppContext) {
        let (attempts, answer) = launch(cx, 3, false);
        assert_eq!(answer.take(), Some(Err("no desktop".to_owned())));
        assert_eq!(attempts.get(), 1);
    }

    #[gpui::test]
    fn a_desktop_that_never_comes_is_given_up_on(cx: &mut TestAppContext) {
        let (attempts, answer) = launch(cx, usize::MAX, true);
        let rounds = GIVE_UP_AFTER.as_secs() / RETRY_EVERY.as_secs();
        for round in 0..rounds {
            assert_eq!(answer.take(), None, "given up after {round} s");
            cx.executor().advance_clock(RETRY_EVERY);
            cx.run_until_parked();
        }
        assert_eq!(answer.take(), Some(Err("no desktop".to_owned())));
        assert_eq!(attempts.get() as u64, rounds + 1);
    }

    /// Wrapped the way gpui's renderer wraps it, and told from its neighbors.
    #[cfg(windows)]
    #[test]
    fn only_a_missing_desktop_is_waited_out() {
        use windows::Win32::Graphics::Dxgi::{
            DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
        };

        let refused = |code| {
            anyhow::Error::from(windows::core::Error::from_hresult(code))
                .context("Creating DirectX resources")
                .context("Creating DirectX renderer")
        };
        assert!(lacks_a_desktop(&refused(
            DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
        )));
        assert!(!lacks_a_desktop(&refused(DXGI_ERROR_DEVICE_REMOVED)));
        assert!(!lacks_a_desktop(&anyhow::Error::msg(
            "failed to find any monitor"
        )));
    }
}
