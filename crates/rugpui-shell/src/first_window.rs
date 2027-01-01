//! Opening the first window in a session that has no desktop.
//!
//! Windows runs programs in sessions that cannot show a window: a service's, a
//! scheduled task's of the `SYSTEM` account, and the one winget's validation
//! starts an installed application in. Most programs never notice and sit there
//! with a window nobody sees. gpui notices, in one of two places:
//!
//! * At start-up, when the process's window station is not interactive. It then
//!   starts headless, and every window it is asked for is an error.
//! * At the window's swap chain, which the system refuses with
//!   `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE` — not available at the time of the
//!   call, but it may become available later.
//!
//! An application that takes the first answer as final is gone a second after
//! its launch, with a panic for an exit code. [`open_first_window`] stays and
//! asks again:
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
//! Only the want of a desktop is waited out. Any other error — a driver that
//! cannot make a device, a display server that is not there — would be the same
//! a second later, and is handed back at once.

use std::time::Duration;

use anyhow::Result;
use gpui::{App, AsyncApp, Task, WindowHandle};

/// How long to leave the session alone between two attempts.
const RETRY_EVERY: Duration = Duration::from_secs(1);

/// How long to go on asking. Long enough for a session that is still being set
/// up; not forever, since a process without a window is one nobody can close.
const GIVE_UP_AFTER: Duration = Duration::from_secs(5 * 60);

/// Opens an application's first window, waiting up to five minutes for a
/// desktop when the session has none to put it on.
///
/// `open` is called once per attempt and has to start from scratch each time,
/// because gpui keeps nothing of a window that failed to open. The error is the
/// last attempt's.
pub async fn open_first_window<V: 'static>(
    cx: &AsyncApp,
    mut open: impl FnMut(&mut App) -> Task<Result<WindowHandle<V>>>,
) -> Result<WindowHandle<V>> {
    let attempt = async || {
        reach_desktop(cx).await?;
        cx.update(&mut open).await
    };
    retry_while(cx, attempt, lacks_a_desktop).await
}

/// Makes `attempt` until it succeeds, fails with an error `passing` does not
/// expect to pass, or has been made for [`GIVE_UP_AFTER`].
async fn retry_while<T>(
    cx: &AsyncApp,
    mut attempt: impl AsyncFnMut() -> Result<T>,
    passing: impl Fn(&anyhow::Error) -> bool,
) -> Result<T> {
    let mut waited = Duration::ZERO;
    loop {
        let error = match attempt().await {
            Ok(opened) => return Ok(opened),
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

#[cfg(windows)]
use windows_desktop::{lacks_a_desktop, reach_desktop};

#[cfg(windows)]
mod windows_desktop {
    use std::fmt;

    use anyhow::{Context as _, Result};
    use gpui::{AsyncApp, GraphicalEnvironment, WindowingRequest};
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_CURRENTLY_AVAILABLE;

    /// Marks the error of a gpui that could not leave headless mode.
    #[derive(Debug)]
    pub(super) struct StillHeadless;

    impl fmt::Display for StillHeadless {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("this session cannot show windows")
        }
    }

    /// Takes gpui out of headless mode, if that is how it had to start. It does
    /// not look again on its own.
    pub(super) async fn reach_desktop(cx: &AsyncApp) -> Result<()> {
        let connecting = cx.update(|cx| {
            cx.graphical_environment().is_none().then(|| {
                cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect()))
            })
        });
        match connecting {
            Some(connecting) => connecting.await.context(StillHeadless),
            None => Ok(()),
        }
    }

    /// Whether `error` is the want of a desktop, in either of its two forms.
    pub(super) fn lacks_a_desktop(error: &anyhow::Error) -> bool {
        error.is::<StillHeadless>()
            || error.chain().any(|cause| {
                cause
                    .downcast_ref::<windows::core::Error>()
                    .is_some_and(|error| error.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE)
            })
    }
}

/// Nothing to do: no other platform starts an application where a desktop may
/// yet turn up.
#[cfg(not(windows))]
async fn reach_desktop(_: &AsyncApp) -> Result<()> {
    Ok(())
}

/// Never, for the reason [`reach_desktop`] has nothing to do.
#[cfg(not(windows))]
fn lacks_a_desktop(_: &anyhow::Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::TestAppContext;

    use super::*;

    /// A launch under way: how many attempts it has made, and how it ended.
    #[derive(Clone, Default)]
    struct Launch {
        attempts: Rc<Cell<u64>>,
        outcome: Rc<RefCell<Option<Result<(), String>>>>,
    }

    /// Starts a launch whose first `failures` attempts fail, with an error that
    /// is or is not expected to pass.
    fn launch(cx: &mut TestAppContext, failures: u64, passing: bool) -> Launch {
        let launch = Launch::default();
        let Launch { attempts, outcome } = launch.clone();
        cx.update(|cx| {
            cx.spawn(async move |cx| {
                let attempt = async || {
                    attempts.set(attempts.get() + 1);
                    anyhow::ensure!(attempts.get() > failures, "no desktop");
                    Ok(())
                };
                let opened = retry_while(cx, attempt, |_| passing).await;
                *outcome.borrow_mut() = Some(opened.map_err(|error| error.to_string()));
            })
            .detach();
        });
        cx.run_until_parked();
        launch
    }

    /// Lets the time between two attempts go by.
    fn wait(cx: &mut TestAppContext) {
        cx.executor().advance_clock(RETRY_EVERY);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_window_that_opens_is_opened_once(cx: &mut TestAppContext) {
        let launch = launch(cx, 0, true);
        assert_eq!(launch.outcome.take(), Some(Ok(())));
        assert_eq!(launch.attempts.get(), 1);
    }

    #[gpui::test]
    fn a_launch_without_a_desktop_waits_for_one(cx: &mut TestAppContext) {
        let launch = launch(cx, 3, true);
        assert_eq!(launch.attempts.get(), 1, "the second attempt did not wait");
        assert_eq!(launch.outcome.take(), None, "the launch was given up");

        for _ in 0..3 {
            wait(cx);
        }
        assert_eq!(launch.outcome.take(), Some(Ok(())));
        assert_eq!(launch.attempts.get(), 4);
    }

    #[gpui::test]
    fn an_error_that_will_not_pass_is_handed_back_at_once(cx: &mut TestAppContext) {
        let launch = launch(cx, 3, false);
        assert_eq!(launch.outcome.take(), Some(Err("no desktop".to_owned())));
        assert_eq!(launch.attempts.get(), 1);
    }

    #[gpui::test]
    fn a_desktop_that_never_comes_is_given_up_on(cx: &mut TestAppContext) {
        let launch = launch(cx, u64::MAX, true);
        let rounds = GIVE_UP_AFTER.as_secs() / RETRY_EVERY.as_secs();
        for round in 0..rounds {
            assert_eq!(launch.outcome.take(), None, "given up after {round} s");
            wait(cx);
        }
        assert_eq!(launch.outcome.take(), Some(Err("no desktop".to_owned())));
        assert_eq!(launch.attempts.get(), rounds + 1);
    }

    /// Both forms, wrapped the way they arrive, and told from their neighbors.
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
        let headless = anyhow::Error::msg("this process's window station is not interactive")
            .context(windows_desktop::StillHeadless);
        assert!(lacks_a_desktop(&headless));
        assert!(lacks_a_desktop(&refused(
            DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
        )));
        assert!(!lacks_a_desktop(&refused(DXGI_ERROR_DEVICE_REMOVED)));
        assert!(!lacks_a_desktop(&anyhow::Error::msg(
            "failed to find any monitor"
        )));
    }
}
