//! Sleep notification → clean recording stop (VERIFY §1 "Sleep": lid close
//! during recording must preserve audio and leave no wedged state).

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{NSWorkspace, NSWorkspaceWillSleepNotification};
use objc2_foundation::{NSNotification, NSObjectProtocol};

/// Registered observer for system-will-sleep. Dropping it unregisters.
pub struct SleepObserver {
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

// The observer token is only used for removeObserver on drop, which the
// workspace notification center accepts from any thread.
unsafe impl Send for SleepObserver {}

impl SleepObserver {
    /// Invoke `on_sleep` when the system is about to sleep. The callback runs
    /// on the notification queue — do minimal work (signal your own thread).
    pub fn register(on_sleep: impl Fn() + Send + Sync + 'static) -> Self {
        let block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            on_sleep();
        });
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceWillSleepNotification),
                None,
                None,
                &block,
            )
        };
        Self { token }
    }
}

impl Drop for SleepObserver {
    fn drop(&mut self) {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let obj: &AnyObject = (*self.token).as_ref();
        unsafe { center.removeObserver(obj) };
    }
}
